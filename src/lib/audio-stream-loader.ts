/**
 * Pending load of one stream URL into the single `<audio>` element.
 *
 * The recovery adapter needs to know exactly when a load may still call
 * `play()`. Keeping the token logic here, outside React, makes the dangerous
 * stop-while-loading path testable without a browser DOM. The port hides the
 * few element members this module needs; `PlayerBar` supplies the real
 * element and the tests supply a scripted double.
 */

import {
  MEDIA_ERR_ABORTED,
  blockedByPolicy,
  type RecoveryFailure,
} from "./playback-recovery.ts";

export interface AudioStreamPort {
  /** DOM `MediaError.code`, or undefined when the element has no error. */
  readonly errorCode: number | undefined;
  readonly duration: number;
  pause(): void;
  /** Assigns the source and starts the element load algorithm. */
  setSource(url: string): void;
  /** `HTMLMediaElement.play()` may still return undefined in old engines. */
  play(): Promise<void> | undefined;
  setPosition(seconds: number): void;
  /** Registers a listener and returns its unsubscribe function. */
  listen(type: "loadedmetadata" | "error", listener: () => void): () => void;
}

export interface StreamLoadTimers {
  after(callback: () => void, delayMs: number): number;
  cancel(handle: number): void;
}

export interface StreamLoadOptions {
  audio: AudioStreamPort;
  url: string;
  position: number | (() => number);
  timeoutMs: number;
  timers: StreamLoadTimers;
  onPosition(position: number, duration: number): void;
  /**
   * Called exactly once when the load settles or is cancelled. The caller uses
   * it to drop its `ownsElement` flag and its reference to this pending load.
   */
  onSettled?(): void;
}

export interface PendingStreamLoad {
  /** Resolves when playback starts, rejects with a `RecoveryFailure` otherwise. */
  promise: Promise<void>;
  /** Aborts the load and rejects the promise; a late event cannot play. */
  cancel(): void;
}

export function beginStreamLoad(options: StreamLoadOptions): PendingStreamLoad {
  const { audio, url, timeoutMs, timers, onPosition, onSettled } = options;
  let settled = false;
  let timeout: number | null = null;
  let unlistenMetadata: (() => void) | null = null;
  let unlistenError: (() => void) | null = null;
  let resolvePromise: (() => void) | null = null;
  let rejectPromise: ((failure: RecoveryFailure) => void) | null = null;

  const promise = new Promise<void>((resolve, reject) => {
    resolvePromise = resolve;
    rejectPromise = reject;
  });

  const cleanup = () => {
    if (timeout !== null) {
      timers.cancel(timeout);
      timeout = null;
    }
    unlistenMetadata?.();
    unlistenError?.();
    unlistenMetadata = null;
    unlistenError = null;
  };

  const finish = (settle: () => void) => {
    if (settled) return;
    settled = true;
    cleanup();
    onSettled?.();
    settle();
  };

  const fail = (failure: RecoveryFailure) => {
    finish(() => rejectPromise?.(failure));
  };

  const rejectPlay = (error: unknown) => {
    const mediaCode = audio.errorCode;
    if (mediaCode === MEDIA_ERR_ABORTED) {
      fail({ code: "cancelled", retryable: false });
      return;
    }
    if (mediaCode) {
      fail({ code: "media", mediaCode, retryable: true });
      return;
    }
    const name =
      typeof error === "object" && error !== null && "name" in error
        ? (error as { name?: unknown }).name
        : null;
    if (name === "AbortError") {
      fail({ code: "cancelled", retryable: false });
      return;
    }
    if (blockedByPolicy(error)) {
      fail({ code: "blocked", retryable: false });
      return;
    }
    // The cause is unknown, but it is not an autoplay policy decision. Keep
    // the normal retry budget: a transient element failure may heal by itself.
    fail({ code: "unknown", retryable: true });
  };

  const onMetadata = () => {
    if (settled) return;
    try {
      const duration = Number.isFinite(audio.duration) ? audio.duration : null;
      const position = typeof options.position === "function" ? options.position() : options.position;
      const limit = duration === null ? position : Math.max(0, duration - 0.25);
      const start = Math.min(limit, Math.max(0, position));
      if (start > 0) audio.setPosition(start);
      onPosition(start, duration ?? position);
    } catch {
      // Restoring the position is best effort; playback still starts.
    }
    let attempt: Promise<void> | undefined;
    try {
      attempt = audio.play();
    } catch (error) {
      rejectPlay(error);
      return;
    }
    if (!attempt) {
      finish(() => resolvePromise?.());
      return;
    }
    attempt.then(
      () => finish(() => resolvePromise?.()),
      (error: unknown) => {
        if (settled) return;
        rejectPlay(error);
      },
    );
  };

  const onMediaError = () => {
    if (settled) return;
    const mediaCode = audio.errorCode ?? 0;
    // An abort belongs to the resource that was replaced, not to this load.
    if (mediaCode === MEDIA_ERR_ABORTED) return;
    fail({ code: "media", mediaCode, retryable: true });
  };

  const cancel = () => {
    if (settled) return;
    audio.pause();
    fail({ code: "cancelled", retryable: false });
  };

  unlistenMetadata = audio.listen("loadedmetadata", onMetadata);
  unlistenError = audio.listen("error", onMediaError);
  timeout = timers.after(() => {
    if (settled) return;
    fail({ code: "network", message: "the stream timed out", retryable: true });
  }, timeoutMs);
  audio.pause();
  audio.setSource(url);

  return { promise, cancel };
}
