export type Tone = "default" | "muted" | "ok" | "warn" | "err" | "accent";

export interface AppInfo {
  name: string;
  version: string;
  coreApiVersion: string;
  platform: string;
  dataDir: string;
  startupMs: number;
  modulesInstalled: number;
  modulesEnabled: number;
  uptimeMs: number;
  theme: string;
  accent: string;
}

export interface UiSettings {
  sidebarWidth: number;
  sidebarCollapsed: boolean;
  dockWidth: number;
  dockOpen: boolean;
  dockTab: "text" | "queue";
  miniLyrics: boolean;
  karaokeAutoScroll: boolean;
  density: "normal" | "compact";
  wallpaper: string;
  wallpaperOpacity: number;
  wallpaperDim: number;
  wallpaperBlur: number;
}

export interface Settings {
  locale: string;
  theme: string;
  accent: string;
  customAccent: string;
  /** Base tone of the theme; `undefined` means the theme default. */
  baseColor?: string;
  /** Main text colour; `undefined` follows the active theme and base tone. */
  textColor?: string;
  startupPage: string;
  reducedMotion: boolean;
  fontScale: number;
  tickIntervalMs: number;
  logLevel: string;
  maxLogEntries: number;
  showInternalLogs: boolean;
  /** Public provider flags; both default to `true`. */
  lyricsGenius: boolean;
  lyricsOvh: boolean;
  ui?: UiSettings;
}

export interface ThemeMeta {
  id: string;
  name: string;
  base: string;
}

export interface CustomTheme {
  name: string;
  base: string;
  tokens: Record<string, string>;
}

export interface PermissionSpec {
  name: string;
  title: string;
  description: string;
  risk: string;
  auto_grant: boolean;
}

export interface PermissionState {
  name: string;
  title: string;
  description: string;
  risk: string;
  required: boolean;
  granted: boolean;
  implicit: boolean;
  autoGrant: boolean;
}

export interface ModuleInfo {
  id: string;
  name: string;
  version: string;
  description: string;
  author: string | null;
  installedAt: string;
  enabled: boolean;
  builtin: boolean;
  runtime: string;
  apiVersion: string;
  coreApiVersion: string;
  compatible: boolean;
  status: string;
  statusDetail: string | null;
  issues: string[];
  permissions: PermissionState[];
  capabilities: string[];
  directory: string;
  manifestPath: string;
}

export interface ModuleView {
  moduleId: string;
  revision: number;
  ui: UiNode | null;
}

export interface ProviderStat {
  provider: string;
  calls: number;
  successes: number;
  empty: number;
  errors: number;
  rateLimited: number;
  unavailable: number;
  totalMs: number;
  lastMs: number;
}

export interface Diagnostics {
  appVersion: string;
  coreApiVersion: string;
  platform: string;
  startupMs: number;
  uptimeMs: number;
  rssBytes: number;
  virtualBytes: number;
  modulesInstalled: number;
  modulesEnabled: number;
  wasmInstances: number;
  pluginCalls: number;
  eventSubscribers: number;
  lyricsProviders: ProviderStat[];
}

export interface SystemMetrics {
  cpuPercent: number;
  cpuCores: number;
  memoryPercent: number;
  memoryUsedBytes: number;
  memoryTotalBytes: number;
  memoryAvailableBytes: number;
  diskPercent: number;
  diskUsedBytes: number;
  diskTotalBytes: number;
  diskFreeBytes: number;
  diskLabel: string;
}

export interface LogEntry {
  ts: number;
  level: string;
  target: string;
  message: string;
}

export interface CatalogItem {
  id: string;
  name: string;
  summary: string;
  vendor: string;
  version: string;
  kind: string;
  status: string;
  tags: string[];
  notes: string;
}

export interface CoreEvent {
  kind: string;
  moduleId: string | null;
  name: string;
  payload: unknown;
  ts: number;
}

/* ---------------------------------------------------------------- *
 * Shared audio player.
 * ---------------------------------------------------------------- */

export interface MediaTrack {
  id: string;
  /** Record source; old queues and history files are read as `yandex`. */
  source?: string;
  title: string;
  artists: string[];
  genres?: string[];
  version?: string | null;
  isrc?: string | null;
  /** Identifiers of the artists in the same order as their names. */
  artistIds?: string[];
  album?: string | null;
  albumId?: string | null;
  coverUrl?: string | null;
  durationMs?: number | null;
  /** False when the provider knows that the track cannot be streamed. */
  available?: boolean;
  /** Mirrors the like state of the account. */
  liked?: boolean;
}

/** Sparse user edits of a local recording. */
export interface LocalTrackMetadata {
  title?: string | null;
  artist?: string | null;
  album?: string | null;
  albumArtist?: string | null;
  trackNumber?: number | null;
  year?: number | null;
  genre?: string | null;
}

/** A row of the local library. The file path stays inside the host. */
export interface LocalTrack {
  id: string;
  /** Effective values: the original tag unless an override is present. */
  title: string;
  artist: string;
  album?: string | null;
  albumArtist?: string | null;
  trackNumber?: number | null;
  year?: number | null;
  genre?: string | null;
  durationMs?: number | null;
  /** Opaque `asset:` URL of the cached artwork. */
  coverUrl?: string | null;
  available: boolean;
  addedAt: number;
  original: LocalTrackMetadata;
  overrides?: LocalTrackMetadata | null;
}

export interface LocalFacets {
  artists: string[];
  albums: string[];
  genres: string[];
}

export interface LocalQuery {
  text: string;
  availability: "all" | "available" | "unavailable";
  artist?: string | null;
  album?: string | null;
  genre?: string | null;
  sort: "title" | "artist" | "album" | "duration" | "added";
  direction: "asc" | "desc";
}

export interface LocalQueryResult {
  tracks: LocalTrack[];
  facets: LocalFacets;
  total: number;
  available: number;
  unavailable: number;
}

export interface LocalRoot {
  id: string;
  path: string;
  addedAt: number;
}

export interface LocalRootsResult {
  canceled: boolean;
  roots: LocalRoot[];
}

export interface LocalImportFailure {
  name: string;
  message: string;
}

export interface LocalImportReport {
  canceled: boolean;
  imported: number;
  duplicates: number;
  failed: LocalImportFailure[];
}

export interface LocalImportResult {
  report: LocalImportReport;
  tracks: LocalTrack[];
}

export interface LocalScanFailure {
  name: string;
  message: string;
}

export interface LocalScanReport {
  canceled: boolean;
  complete: boolean;
  found: number;
  imported: number;
  duplicates: number;
  unsupported: number;
  errors: number;
  failures: LocalScanFailure[];
}

export interface LocalScanResult {
  report: LocalScanReport;
  tracks: LocalTrack[];
}

export interface LocalScanProgress {
  phase: "walking" | "importing" | "done";
  scanned: number;
  total: number;
  imported: number;
  duplicates: number;
  unsupported: number;
  errors: number;
}

export interface LocalPlaylistItem {
  index: number;
  trackId: string;
  source: string;
  title: string;
  artist: string;
  album?: string | null;
  durationMs?: number | null;
  coverUrl?: string | null;
  available: boolean;
}

export interface LocalPlaylist {
  id: string;
  name: string;
  createdAt: number;
  updatedAt: number;
  items: LocalPlaylistItem[];
  playable: number;
}

/* ---------------------------------------------------------------- *
 * Unified music collection.
 * ---------------------------------------------------------------- */

/** One row of the collection. The source is part of the identity. */
export interface FavoriteArtist {
  key: { source: "yandex" | "musicbrainz"; id: string };
  name: string;
}

export interface ArtistTrack {
  track: CollectionTrack;
  sources: CollectionTrack[];
  isrcs: string[];
  popular: boolean;
}

export interface ArtistPageData {
  name: string;
  coverUrl: string | null;
  yandexId: string | null;
  musicbrainzId: string | null;
  moreRecordings: boolean;
  albums: {
    source: "yandex" | "genius" | "deezer" | "fkcensor";
    id: string;
    title: string;
    artist: string;
    year: number | null;
    coverUrl: string | null;
    geniusId: string | null;
  }[];
  tracks: ArtistTrack[];
  failedSources: string[];
}

export interface CollectionTrack {
  recordingSources?: CollectionKey[];
  savedRecording?: { key: CollectionKey; version?: string | null } | null;
  source: string;
  id: string;
  title: string;
  artists: string[];
  /** Identifiers of the artists in the same order as their names. */
  artistIds?: string[];
  genres?: string[];
  album?: string | null;
  /** Identifier of the album, used by the player to open the album page. */
  albumId?: string | null;
  durationMs?: number | null;
  coverUrl?: string | null;
  available: boolean;
  liked: boolean;
  /** Yandex version marker; never used to merge recordings. */
  version?: string | null;
}

export interface CollectionKey {
  source: string;
  trackId: string;
}

export interface CollectionYandex {
  connected: boolean;
  login?: string | null;
  warning?: string | null;
  likedTotal: number;
  likedLoaded: number;
  nextCursor?: string | null;
}

export interface CollectionLikesPage {
  items: CollectionTrack[];
  nextCursor: string | null;
  total: number;
}

export interface CollectionPlaylistItem extends CollectionTrack {
  index: number;
}

export interface CollectionPlaylist {
  id: string;
  name: string;
  createdAt: number;
  updatedAt: number;
  total: number;
  playable: number;
  items: CollectionPlaylistItem[];
}

export interface CollectionSnapshot {
  tracks: CollectionTrack[];
  liked: CollectionTrack[];
  local: CollectionTrack[];
  playlists: CollectionPlaylist[];
  likedKeys: CollectionKey[];
  localTotal: number;
  yandex: CollectionYandex;
}

export interface LocalRelinkDifference {
  field: string;
  before: string;
  after: string;
}

export interface LocalRelinkPreview {
  trackId: string;
  fileName: string;
  requiresConfirmation: boolean;
  differences: LocalRelinkDifference[];
}

export interface LocalRelinkResult {
  track: LocalTrack;
  tracks: LocalTrack[];
  playlists: LocalPlaylist[];
}

export interface TrackLyrics {
  trackId: string;
  source: "yandex" | "genius" | "lyricsovh" | null;
  text: string | null;
  note: string | null;
}

export interface TimedWord {
  text: string;
  startMs: number;
  endMs: number;
}

export interface TimedLine {
  text: string;
  startMs: number;
  endMs: number;
  words: TimedWord[];
}

export interface TrackTimedLyrics {
  trackId: string;
  source: "betterlyrics" | "lrclib" | "unison" | null;
  lines: TimedLine[];
  creditUrl?: string | null;
  submitterLabel?: string | null;
  submitterUrl?: string | null;
}

export interface UiTimedWord {
  text: string;
  startMs: number;
  endMs: number;
}

export interface UiTimedLine {
  text: string;
  startMs: number;
  endMs?: number;
  words?: UiTimedWord[];
}

/** Additive node: a module may hand real time-coded lyrics to the shell dock. */
export interface UiTimedLyrics extends UiBase {
  type: "timedLyrics";
  lines: UiTimedLine[];
  source?: string | null;
  sync?: boolean;
  trackId?: string | null;
}

export interface MediaState {
  mixStart?: number;
  artistOrigin?: { source: string; trackId: string };
  playbackId: number;
  playbackSource?: string;
  playbackEditionUnverified?: boolean;
  owner: string;
  track: MediaTrack | null;
  url: string | null;
  queue: MediaTrack[];
  index: number;
  playing: boolean;
  preview: boolean;
  error: string | null;
  /** Radio station of the session, for example `user:onyourwave`. */
  station?: string | null;
  lastDislike?: MediaTrack | null;
  waveSeed?: MediaTrack | null;
  waveArtist?: FavoriteArtist | null;
  dislikedTracks?: { source: string; trackId: string }[];
  shuffle: boolean;
  repeat: "off" | "all" | "one" | "";
  revision: number;
  /** Bumped when the playable link of the current track changes. */
  streamRevision: number;
}

/** Summary of an `.ehub` package shown before installation. */
export interface ModulePackagePreview {
  id: string;
  name: string;
  version: string;
  description: string;
  author: string | null;
  homepage: string | null;
  apiVersion: string;
  coreApiVersion: string;
  compatible: boolean;
  permissions: string[];
  capabilities: string[];
  fileCount: number;
  sizeBytes: number;
  entry: string;
  installedVersion: string | null;
}

/* ---------------------------------------------------------------- *
 * Declarative UI tree exchanged with sandboxed modules.
 * ---------------------------------------------------------------- */

interface UiBase {
  type: string;
  id?: string;
  tone?: Tone;
  /** Lets the node take the free space of a horizontal stack. */
  grow?: boolean;
}

export interface UiStack extends UiBase {
  type: "stack";
  dir?: "vertical" | "horizontal";
  gap?: number;
  children?: UiNode[];
}

export interface UiPanel extends UiBase {
  type: "panel";
  title?: string;
  subtitle?: string;
  children?: UiNode[];
}

export interface UiGrid extends UiBase {
  type: "grid";
  columns?: number;
  children?: UiNode[];
}

export interface UiText extends UiBase {
  type: "text";
  value?: string;
  size?: "sm" | "md" | "lg";
  /**
   * Semantic name of an icon drawn before the text. The host owns the glyph,
   * so a module never ships a picture of its own.
   */
  icon?: string;
}

export interface UiHeading extends UiBase {
  type: "heading";
  value?: string;
}

export interface UiMetric extends UiBase {
  type: "metric";
  label?: string;
  value?: string;
  unit?: string;
}

export interface UiKeyValue extends UiBase {
  type: "kv";
  items?: Array<{ key: string; value: string }>;
}

export interface UiList extends UiBase {
  type: "list";
  items?: Array<{ title: string; subtitle?: string; badge?: string; tone?: Tone }>;
}

export interface UiTable extends UiBase {
  type: "table";
  columns?: string[];
  rows?: string[][];
}

export interface UiDivider extends UiBase {
  type: "divider";
}

export interface UiButton extends UiBase {
  type: "button";
  pressed?: boolean;
  label?: string;
  action?: string;
  variant?: "default" | "accent" | "danger";
  /**
   * Semantic name of an icon. When it is set the host draws the icon of the
   * active theme instead of the label; the label stays the tooltip and the
   * accessible name of the button. Without it the label is drawn as before.
   */
  icon?: string;
}

export interface UiInput extends UiBase {
  submitLabel?: string;
  type: "input";
  label?: string;
  placeholder?: string;
  value?: string;
  /** Action sent after the latest input value when the user presses Enter. */
  enterAction?: string;
}

export interface UiLog extends UiBase {
  type: "log";
  items?: Array<{ ts?: string; level?: string; message: string }>;
}

export interface UiBadge extends UiBase {
  type: "badge";
  value?: string;
}

export interface UiBar extends UiBase {
  type: "bar";
  label?: string;
  value?: number;
  max?: number;
}

export interface UiSpacer extends UiBase {
  type: "spacer";
}

export interface UiImage extends UiBase {
  type: "image";
  src?: string;
  alt?: string;
  /** Square size in pixels; the host clamps it to a sane range. */
  size?: number;
}

export interface UiLink extends UiBase {
  type: "link";
  label?: string;
  href?: string;
}

export interface UiPermission extends UiBase {
  type: "permission";
  permission?: string;
  title?: string;
  description?: string;
}

/** Segmented view switcher used by module pages with several sections. */
export interface UiTabs extends UiBase {
  type: "tabs";
  /** A row of filter chips instead of the primary section tabs. */
  chips?: boolean;
  items?: Array<{ label: string; action: string; active?: boolean }>;
}

export interface UiActions extends UiBase {
  type: "actions";
  label: string;
  items: { label: string; action: string }[];
}

/** Large banner for a station, album or artist. */
export interface UiHero extends UiBase {
  type: "hero";
  cover?: string | null;
  kicker?: string;
  title?: string;
  subtitle?: string;
  description?: string;
  badge?: string;
  actions?: UiNode[];
}

/** Horizontally scrolling group of cards. */
export interface UiShelf extends UiBase {
  type: "shelf";
  title?: string;
  subtitle?: string;
  action?: string;
  actionLabel?: string;
  children?: UiNode[];
}

/** Cover card used on shelves and grids. */
export interface UiCard extends UiBase {
  type: "card";
  cover?: string | null;
  title?: string;
  subtitle?: string;
  badge?: string;
  action?: string;
}

/**
 * Host-rendered music collection. A module requests the block without
 * receiving file paths, credentials or the collection data itself.
 */
export interface UiCollection extends UiBase {
  type: "collection";
  /** Section the collection opens on. */
  section?: "all" | "liked" | "playlists" | "local";
}

/**
 * Host-rendered HitMoz catalogue under the module search field. The module
 * passes the shared query and never receives files or network handles.
 */
export type TrackSearchEdition = "standard" | "uncensored";

export interface UiCatalogSearch extends UiBase {
  uncensored?: boolean;
  allowAudio?: boolean;
  type: "catalogSearch";
  query?: string;
}

/** One row of a track list. */
export interface UiTrack extends UiBase {
  track?: CollectionTrack;
  waveTrack?: MediaTrack;
  dislikeAction?: string;
  disliked?: boolean;
  source?: string;
  type: "track";
  index?: number;
  cover?: string | null;
  title?: string;
  subtitle?: string;
  duration?: string;
  active?: boolean;
  liked?: boolean;
  preview?: boolean;
  unavailable?: boolean;
  playAction?: string;
  likeAction?: string;
  /** Starts a radio station based on this track. */
  waveAction?: string;
  /** Unix epoch milliseconds of the play, rendered in the local time zone. */
  playedAt?: number;
  /** Station the track was played from, if any. */
  station?: string;
}

export type UiNode =
  | UiStack
  | UiPanel
  | UiGrid
  | UiText
  | UiHeading
  | UiMetric
  | UiKeyValue
  | UiList
  | UiTable
  | UiDivider
  | UiButton
  | UiInput
  | UiLog
  | UiBadge
  | UiBar
  | UiSpacer
  | UiImage
  | UiLink
  | UiPermission
  | UiTabs
  | UiActions
  | UiHero
  | UiShelf
  | UiCard
  | UiCollection
  | UiCatalogSearch
  | UiTrack
  | UiTimedLyrics;
