/**
 * Automatic recovery of the current track after a temporary network loss.
 *
 * The player owns exactly one `<audio>` element and the host owns the queue,
 * the index and the play intent. This module never touches the queue: it only
 * decides when to reload the current link, when to ask the host for a fresh
 * link, and how long to wait before the next attempt. The element itself and
 * the DOM events stay in `PlayerBar`, so the logic here is free of browser
 * globals and can be tested with a scripted host.
 *
 * Rules that the transition table encodes:
 * - a network `waiting`/`stalled` event never pauses the player;
 * - a failed link is always reloaded, even when its URL did not change;
 * - a decode error or an expired link asks for one forced re-resolve;
 * - identity is opaque and source-aware: the player passes a `TrackKey` token,
 *   so a late answer for the same id in another source is stale;
 * - a successful playback clears the attempt counter;
 * - `online` is only a hint: being online does not prove that the API or the
 *   CDN is reachable, so the next attempt still has to prove it.
 */

export type RecoveryPhase =
  | "idle"
  | "resolving"
  | "buffering"
  | "playing"
  | "stalled"
  | "retrying"
  | "waiting-network"
  | "failed";

export type RecoveryReason =
  | "network"
  | "server"
  | "rate-limit"
  | "api"
  | "offline"
  | "decode"
  | "unsupported"
  | "blocked"
  | "auth"
  | "stale"
  | null;

export interface RecoveryStatus {
  phase: RecoveryPhase;
  /** Number of scheduled retries that already failed. */
  attempt: number;
  maxAttempts: number;
  /** Delay of the pending retry, when one is scheduled. */
  retryInMs: number | null;
  reason: RecoveryReason;
}

export interface StreamLink {
  url: string;
  /** Host stream revision, used to reload an unchanged URL. */
  revision: number;
}

/**
 * A failure as reported by the host command or by the media element.
 *
 * `code` mirrors the host error codes. `mediaCode` is the DOM
 * `MediaError.code` when the element failed to decode or fetch the stream.
 */
export interface RecoveryFailure {
  code: string;
  message?: string;
  retryable?: boolean;
  status?: number | null;
  retryAfterMs?: number | null;
  mediaCode?: number;
}

/** DOM `MediaError` codes, repeated here to keep the module DOM-free. */
export const MEDIA_ERR_ABORTED = 1;
export const MEDIA_ERR_NETWORK = 2;
export const MEDIA_ERR_DECODE = 3;
export const MEDIA_ERR_SRC_NOT_SUPPORTED = 4;

/** True when a rejected `play()` promise was blocked by the autoplay policy. */
export function blockedByPolicy(error: unknown): boolean {
  return (
    typeof error === "object" &&
    error !== null &&
    "name" in error &&
    (error as { name?: unknown }).name === "NotAllowedError"
  );
}

export type TransportMode = "play" | "pause" | "retry";

/**
 * The single transport decision used by the player bar, the global Space
 * shortcut and the command palette. A failed recovery is retried, not toggled:
 * the host may still report `playing` while the element has no working link.
 */
export function transportMode(phase: RecoveryPhase, playing: boolean): TransportMode {
  if (phase === "failed") return "retry";
  return playing ? "pause" : "play";
}

/** The transport shows Pause only while playback can actually continue. */
export function transportShowsPause(phase: RecoveryPhase, playing: boolean): boolean {
  return playing && phase !== "failed";
}

export interface RecoveryHost {
  /**
   * Resolves a fresh stream link for the current track. The argument is the
   * opaque identity adopted earlier; the player encodes `source + trackId`
   * into it, so this module never compares bare identifiers.
   */
  resolve(trackId: string): Promise<StreamLink>;
  /**
   * Loads the link into the single audio element, waits for metadata, restores
   * the position, starts playback and resolves once the element is playing.
   * The identity is passed back unchanged so the player can verify it too.
   */
  load(trackId: string, link: StreamLink, position: number): Promise<void>;
  schedule(callback: () => void, delayMs: number): number;
  cancel(handle: number): void;
  random(): number;
  isOnline(): boolean;
  report(status: RecoveryStatus): void;
  unavailable?(trackId: string): void;
}

/** Delays before the six automatic retries. */
export const RETRY_DELAYS_MS = [1000, 2000, 4000, 8000, 15000, 30000] as const;
export const RECOVERY_MAX_ATTEMPTS = RETRY_DELAYS_MS.length;
/** A stall is given this long to resolve on its own before a reload. */
export const STALL_GRACE_MS = 8000;
/** `navigator.onLine` is re-read at this interval while the player waits. */
export const OFFLINE_CHECK_MS = 30000;
/** After the retry budget is spent the player still checks this rarely. */
export const RARE_CHECK_MS = 60000;

const JITTER_RATIO = 0.2;

export function initialStatus(): RecoveryStatus {
  return {
    phase: "idle",
    attempt: 0,
    maxAttempts: RECOVERY_MAX_ATTEMPTS,
    retryInMs: null,
    reason: null,
  };
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

/** Normalizes a rejection from the host command or the media adapter. */
export function toFailure(error: unknown): RecoveryFailure {
  if (isRecord(error)) {
    const code = typeof error.code === "string" ? error.code : "unknown";
    return {
      code,
      message: typeof error.message === "string" ? error.message : undefined,
      retryable: typeof error.retryable === "boolean" ? error.retryable : undefined,
      status: typeof error.status === "number" ? error.status : null,
      retryAfterMs:
        typeof error.retryAfterMs === "number" && Number.isFinite(error.retryAfterMs)
          ? Math.max(0, error.retryAfterMs)
          : null,
      mediaCode: typeof error.mediaCode === "number" ? error.mediaCode : undefined,
    };
  }
  return { code: "unknown" };
}

function reasonOf(failure: RecoveryFailure): RecoveryReason {
  if (failure.mediaCode === MEDIA_ERR_DECODE || failure.mediaCode === MEDIA_ERR_SRC_NOT_SUPPORTED) {
    return "decode";
  }
  if (failure.mediaCode === MEDIA_ERR_NETWORK) return "network";
  switch (failure.code) {
    case "network":
    case "timeout":
      return "network";
    case "rate_limit":
      return "rate-limit";
    case "api":
      return failure.status !== null && failure.status !== undefined && failure.status >= 500
        ? "server"
        : "api";
    case "auth":
      return "auth";
    case "stale":
    case "cancelled":
      return "stale";
    case "blocked":
    case "not-allowed":
      return "blocked";
    case "decode":
    case "expired":
      return "decode";
    case "unsupported":
    case "not_found":
    case "unavailable":
    case "original_version_unavailable":
    case "input":
      return "unsupported";
    default:
      return "network";
  }
}

function isRetryable(failure: RecoveryFailure): boolean {
  if (failure.code === "stale" || failure.code === "cancelled" || failure.code === "auth") {
    return false;
  }
  if (failure.code === "input" || failure.code === "unsupported" || failure.code === "blocked") {
    return false;
  }
  if (failure.mediaCode === MEDIA_ERR_ABORTED) return false;
  // The HTTP status is stronger evidence than a coarse reason: a 404/403 is
  // permanent even when the host forgot to mark it retryable, while a 429 or
  // any 5xx must keep the automatic recovery alive.
  if (failure.status !== null && failure.status !== undefined) {
    if (failure.status === 408 || failure.status === 429) return true;
    if (failure.status >= 400 && failure.status < 500) return false;
    if (failure.status >= 500) return true;
  }
  if (typeof failure.retryable === "boolean") return failure.retryable;
  if (failure.mediaCode !== undefined) return true;
  return true;
}

export class PlaybackRecovery {
  private readonly host: RecoveryHost;
  private trackId: string | null = null;
  private link: StreamLink | null = null;
  private phase: RecoveryPhase = "idle";
  private reason: RecoveryReason = null;
  private attempt = 0;
  private position = 0;
  private intent = false;
  private timer: number | null = null;
  private retryInMs: number | null = null;
  private generation = 0;
  private busy = false;
  /** One decode/expired link gets a forced re-resolve per failure cycle. */
  private forced = false;

  constructor(host: RecoveryHost) {
    this.host = host;
  }

  get status(): RecoveryStatus {
    return {
      phase: this.phase,
      attempt: this.attempt,
      maxAttempts: RECOVERY_MAX_ATTEMPTS,
      retryInMs: this.retryInMs,
      reason: this.reason,
    };
  }

  /**
   * Called whenever the host state changes. A new track starts a new recovery
   * cycle; a new link for the same track only refreshes the link.
   */
  adopt(trackId: string | null, link: StreamLink | null, playing: boolean): void {
    const changed = trackId !== this.trackId;
    this.trackId = trackId;
    if (link) this.link = link;
    this.intent = playing;
    if (changed) {
      this.generation += 1;
      this.cancelTimer();
      this.busy = false;
      this.attempt = 0;
      this.position = 0;
      this.forced = false;
      this.reason = null;
      this.phase = trackId && playing ? "buffering" : "idle";
      this.emit();
      return;
    }
    if (!playing) {
      if (this.phase !== "idle") this.manualPause();
      return;
    }
    if (this.phase === "idle" && link) {
      this.phase = "buffering";
      this.emit();
    }
  }

  /** Stores the position that a reload must restore. */
  notePosition(positionSeconds: number): void {
    if (Number.isFinite(positionSeconds) && positionSeconds >= 0) {
      this.position = positionSeconds;
    }
  }

  /** Playback started: the retry cycle is over and the counter is reset. */
  notifyPlaying(trackId: string): void {
    if (trackId !== this.trackId || !this.intent) return;
    this.generation += 1;
    this.cancelTimer();
    this.busy = false;
    this.attempt = 0;
    this.forced = false;
    this.reason = null;
    this.retryInMs = null;
    this.phase = "playing";
    this.emit();
  }

  /**
   * The element is waiting for data. This is not a pause: the player keeps the
   * intent, gives the element a grace period and only then reloads the same
   * link from the saved position.
   */
  notifyStalled(trackId: string, positionSeconds: number): void {
    if (trackId !== this.trackId || !this.intent) return;
    if (this.phase !== "playing" && this.phase !== "buffering" && this.phase !== "stalled") {
      return;
    }
    this.notePosition(positionSeconds);
    if (this.phase === "stalled") return;
    this.phase = "stalled";
    this.reason = "network";
    this.retryInMs = null;
    this.emit();
    this.scheduleTimer(STALL_GRACE_MS, () => {
      if (this.phase !== "stalled" || !this.intent) return;
      void this.startAttempt({ forceResolve: false });
    });
  }

  /** A media element error. `mediaCode` is usually `audio.error?.code`. */
  notifyMediaError(trackId: string, mediaCode: number, positionSeconds: number): void {
    if (trackId !== this.trackId || !this.intent) return;
    if (mediaCode === MEDIA_ERR_ABORTED) return;
    if (this.phase === "failed" || this.phase === "waiting-network") return;
    this.notePosition(positionSeconds);
    // The adapter is already loading this link and will reject on its own.
    if (this.busy) return;
    this.handleFailure({
      code: mediaCode === MEDIA_ERR_NETWORK ? "network" : "decode",
      mediaCode,
      retryable: true,
    });
  }

  /** `play()` was rejected, usually by the autoplay policy. */
  notifyBlocked(trackId: string): void {
    if (trackId !== this.trackId) return;
    if (this.busy) return;
    this.handleFailure({ code: "blocked", retryable: false });
  }

  /**
   * A declarative `play()` promise was rejected. The promise alone says
   * nothing about the cause: a media error means a bad stream, a
   * `NotAllowedError` means the autoplay policy, and an abort belongs to a
   * load that has already been superseded. Classifying all of them as
   * "blocked" would stop recovery for an expired link.
   */
  notifyPlayRejected(
    trackId: string,
    error: unknown,
    mediaCode: number | undefined,
    positionSeconds: number,
  ): void {
    if (trackId !== this.trackId || !this.intent) return;
    if (this.phase === "failed" || this.phase === "waiting-network") return;
    if (this.busy) return;
    if (mediaCode === MEDIA_ERR_ABORTED) return;
    if (mediaCode) {
      this.notifyMediaError(trackId, mediaCode, positionSeconds);
      return;
    }
    const name =
      typeof error === "object" && error !== null && "name" in error
        ? (error as { name?: unknown }).name
        : null;
    // A new `load()` or a pause rejects the previous `play()` with AbortError.
    // It is not a failure of the current playback attempt.
    if (name === "AbortError") return;
    if (blockedByPolicy(error)) {
      this.notifyBlocked(trackId);
      return;
    }
    this.notePosition(positionSeconds);
    this.handleFailure({ code: "unknown", retryable: true });
  }

  /** A hint only: the network is gone and the player should not keep hammering. */
  notifyOffline(): void {
    if (!this.intent) return;
    if (this.phase === "retrying" || this.phase === "resolving" || this.phase === "stalled") {
      this.waitForNetwork();
    }
  }

  /** A hint only: try once at once, without treating the hint as proof. */
  notifyOnline(): void {
    if (!this.intent) return;
    if (this.phase === "waiting-network") {
      void this.startAttempt({ forceResolve: false });
    }
  }

  /** The user paused: every pending job belongs to the previous intent. */
  manualPause(): void {
    this.generation += 1;
    this.cancelTimer();
    this.busy = false;
    this.intent = false;
    this.attempt = 0;
    this.forced = false;
    this.reason = null;
    this.retryInMs = null;
    this.phase = "idle";
    this.emit();
  }

  /** The user pressed play while the player was stalled or failed. */
  manualPlay(): void {
    if (!this.trackId) return;
    this.intent = true;
    this.generation += 1;
    this.cancelTimer();
    this.busy = false;
    this.attempt = 0;
    this.forced = true;
    this.reason = null;
    this.retryInMs = null;
    void this.startAttempt({ forceResolve: true });
  }

  /** Applies the retry budget to one failed resolve/load. */
  private handleFailure(error: unknown): void {
    const failure = toFailure(error);
    const reason = reasonOf(failure);
    if (reason === "stale") {
      // The request belonged to an old session. There is nothing to recover,
      // and the player must not keep a spinner for a track it no longer owns.
      this.cancelTimer();
      this.busy = false;
      this.phase = "idle";
      this.reason = null;
      this.emit();
      return;
    }
    if (!this.intent) return;

    const mediaCode = failure.mediaCode;
    const decodeFailure =
      mediaCode === MEDIA_ERR_DECODE || mediaCode === MEDIA_ERR_SRC_NOT_SUPPORTED;
    const networkMediaFailure = mediaCode === MEDIA_ERR_NETWORK;

    // A broken link or a decode error asks for exactly one fresh signature.
    if ((decodeFailure || (networkMediaFailure && this.attempt >= 1)) && !this.forced) {
      this.forced = true;
      void this.startAttempt({ forceResolve: true, reason: reason === "decode" ? "decode" : "network" });
      return;
    }

    if (!isRetryable(failure)) {
      this.failPermanently(reason, failure);
      return;
    }
    if (!this.host.isOnline()) {
      this.waitForNetwork();
      return;
    }
    // A replacement URL and one short retry both failed to decode.
    // A network outage still gets the full retry budget.
    if ((decodeFailure && this.forced && this.attempt > 0) || this.attempt >= RECOVERY_MAX_ATTEMPTS) {
      this.failPermanently(reason, failure);
      return;
    }

    this.attempt += 1;
    const requested = failure.retryAfterMs;
    const base = RETRY_DELAYS_MS[this.attempt - 1];
    const delay =
      typeof requested === "number" && requested > 0 ? requested : this.withJitter(base);
    this.reason = reason;
    this.retryInMs = delay;
    this.phase = "retrying";
    this.emit();
    this.scheduleTimer(delay, () => {
      void this.startAttempt({ forceResolve: false });
    });
  }

  private withJitter(delayMs: number): number {
    const factor = 1 - JITTER_RATIO + 2 * JITTER_RATIO * this.host.random();
    return Math.round(delayMs * factor);
  }

  private async startAttempt(options: {
    forceResolve: boolean;
    reason?: RecoveryReason;
  }): Promise<void> {
    if (!this.intent || !this.trackId) return;
    this.cancelTimer();
    this.retryInMs = null;
    if (!this.host.isOnline()) {
      this.waitForNetwork();
      return;
    }
    const trackId = this.trackId;
    const generation = ++this.generation;
    this.busy = true;

    if (options.forceResolve || !this.link) {
      this.phase = "resolving";
      this.reason = options.reason ?? "network";
      this.emit();
      let link: StreamLink;
      try {
        link = await this.host.resolve(trackId);
      } catch (error) {
        if (generation !== this.generation || trackId !== this.trackId) return;
        this.busy = false;
        // A failed resolution proves nothing about the old link, but the old
        // link is exactly the one that just failed to decode. The next attempt
        // must ask for a new signature instead of replaying a known bad URL.
        this.link = null;
        this.handleFailure(error);
        return;
      }
      if (generation !== this.generation || trackId !== this.trackId) return;
      this.link = link;
    }

    const link = this.link;
    if (!link) {
      this.busy = false;
      this.handleFailure({ code: "api", retryable: true });
      return;
    }

    this.phase = "buffering";
    this.reason = null;
    this.emit();
    try {
      await this.host.load(trackId, link, this.position);
    } catch (error) {
      if (generation !== this.generation || trackId !== this.trackId) return;
      this.busy = false;
      this.handleFailure(error);
      return;
    }
    if (generation !== this.generation || trackId !== this.trackId) return;
    this.busy = false;
    this.cancelTimer();
    this.attempt = 0;
    this.forced = false;
    this.reason = null;
    this.retryInMs = null;
    this.phase = "playing";
    this.emit();
  }

  private waitForNetwork(): void {
    if (!this.intent) return;
    this.generation += 1;
    this.cancelTimer();
    this.busy = false;
    this.phase = "waiting-network";
    this.reason = "offline";
    this.retryInMs = null;
    this.emit();
    this.scheduleTimer(OFFLINE_CHECK_MS, () => {
      if (this.phase !== "waiting-network" || !this.intent) return;
      if (!this.host.isOnline()) {
        this.waitForNetwork();
        return;
      }
      void this.startAttempt({ forceResolve: false });
    });
  }

  private failPermanently(reason: RecoveryReason, failure: RecoveryFailure): void {
    this.generation += 1;
    this.cancelTimer();
    this.busy = false;
    this.attempt = RECOVERY_MAX_ATTEMPTS;
    this.retryInMs = null;
    this.reason = reason;
    this.phase = "failed";
    this.emit();
    if (this.trackId && this.host.isOnline() &&
        (reason === "decode" || reason === "unsupported" || failure.status === 404 || failure.status === 410)) {
      this.host.unavailable?.(this.trackId);
      return;
    }
    // A non-retryable 4xx will not become valid by itself. Only failures that
    // may still heal (network, server, rate limit) get the rare check, so a
    // missing track does not wake the resolver every minute forever.
    if (
      isRetryable(failure) &&
      (reason === "network" || reason === "server" || reason === "rate-limit" || reason === "api")
    ) {
      this.scheduleRareCheck();
    }
  }

  private scheduleRareCheck(): void {
    this.scheduleTimer(RARE_CHECK_MS, () => {
      if (this.phase !== "failed" || !this.intent) return;
      void this.startAttempt({ forceResolve: true });
    });
  }

  private scheduleTimer(delayMs: number, callback: () => void): void {
    this.cancelTimer();
    this.timer = this.host.schedule(() => {
      this.timer = null;
      callback();
    }, delayMs);
  }

  private cancelTimer(): void {
    if (this.timer !== null) {
      this.host.cancel(this.timer);
      this.timer = null;
    }
    this.retryInMs = null;
  }

  private emit(): void {
    this.host.report(this.status);
  }
}
