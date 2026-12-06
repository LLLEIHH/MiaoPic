/**
 * @miaopic/plugin-sdk — Official TypeScript Definitions for MiaoPic v3 Sidecar Plugins.
 */

export declare const JSONRPC_VERSION = '2.0';
export declare const RPC_ERR_PARSE = -32700;
export declare const RPC_ERR_INVALID_REQUEST = -32600;
export declare const RPC_ERR_METHOD_NOT_FOUND = -32601;
export declare const RPC_ERR_INVALID_PARAMS = -32602;
export declare const RPC_ERR_INTERNAL = -32603;
export declare const RPC_ERR_PERMISSION_DENIED = -32003;
export declare const RPC_ERR_READ_ONLY = -32004;
export declare const RPC_ERR_CANCELLED = -32005;
export declare const RPC_ERR_NOT_FOUND = -32006;
export declare const RPC_ERR_IO = -32007;

export type ToastTone = 'success' | 'info' | 'warning' | 'error';

export interface HostInfo {
  appVersion: string;
  apiVersion: string;
  pluginId: string;
  pluginDir: string;
  dataDir: string | null;
  readOnly: boolean;
  libraryOpen: boolean;
  permissions: string[];
}

export interface TagRef {
  id: string;
  name: string;
  color: string | null;
}

export interface TagInfo extends TagRef {
  groupName: string;
  assetCount: number;
}

export interface FolderRef {
  id: string;
  name: string;
}

export interface FolderNode {
  id: string;
  name: string;
  assetCount: number;
  totalCount: number;
  color: string | null;
  icon: string | null;
  children: FolderNode[];
}

export interface PaletteSwatch {
  rank: number;
  hex: string;
  labL: number;
  labA: number;
  labB: number;
  ratio: number;
}

export interface AssetDetail {
  id: string;
  fileName: string;
  ext: string;
  fileHash: string;
  fileSize: number;
  naturalWidth: number;
  naturalHeight: number;
  aspectRatio: number;
  colorMode: string;
  bitDepth: number;
  iccProfile: string | null;
  hdrType: string;
  rating: number;
  note: string;
  sourceUrl: string;
  importedAt: number;
  mtimeMs: number;
  rootName: string;
  absPath: string;
  isOffline: boolean;
  tags: TagRef[];
  folders: FolderRef[];
  palettes: PaletteSwatch[];
}

export interface AssetCard {
  id: string;
  fileName: string;
  ext: string;
  fileHash: string;
  naturalWidth: number;
  naturalHeight: number;
  aspectRatio: number;
  rating: number;
  note: string;
  sourceUrl: string;
  absPath: string;
  isOffline: boolean;
  hdrType: string;
}

export interface AssetQueryParams {
  queryText?: string;
  folderId?: string;
  tagIds?: string[];
  minRating?: number;
  limit?: number;
  offset?: number;
}

export interface AssetQueryResult {
  total: number;
  items: AssetCard[];
}

export interface AssetMetaPatch {
  rating?: number;
  note?: string;
  sourceUrl?: string;
  addTags?: string[];
  removeTags?: string[];
}

export interface MetaEntryInput {
  metaKey: string;
  metaValue: string;
  numValue: number | null;
}

export interface AssetMetaItem {
  metaKey: string;
  metaValue: string;
  numValue: number | null;
  updatedAt: number;
}

export interface KvEntry {
  key: string;
  value: unknown;
  updatedAt: number;
}

export interface MagickStatus {
  available: boolean;
  binPath: string | null;
  source: string | null;
  configDir: string | null;
  maxConcurrency: number;
}

export interface MediaProbeInfo {
  format: string;
  width: number;
  height: number;
  aspectRatio: number;
  fileSize: number;
  supportsAlpha: boolean;
}

export interface MediaExportParams {
  assetId?: string;
  sourcePath?: string;
  outputPath: string;
  format?: 'png' | 'jpg' | 'webp';
  quality?: number;
  lossless?: boolean;
  maxEdge?: number;
  hdrToSdr?: boolean;
  toneMap?: 'auto' | 'agx' | 'bt2390' | 'aces' | 'reinhard' | 'clamp';
  exposureEv?: number;
  backgroundHex?: string;
  overwriteOriginal?: boolean;
  overwriteConfirmed?: boolean;
}

export interface MediaExportResult {
  outputPath: string;
  width: number;
  height: number;
  bytes: number;
  format?: string;
  hdrConverted?: boolean;
  sourceHdrKind?: string;
  toneMapUsed?: string | null;
  overwritten?: boolean;
  removedOriginalPath?: string | null;
}

export class HostRpcError extends Error {
  readonly code: number;
  readonly rpcMessage: string;
  constructor(code: number, message: string);
}

export declare const MetaEntry: {
  text(metaKey: string, metaValue: string): MetaEntryInput;
  number(metaKey: string, value: number, label?: string): MetaEntryInput;
};

export class ActionOutcome {
  ok: boolean;
  summary: string;
  details: Record<string, unknown>;
  toastTone?: ToastTone;

  constructor(init?: {
    ok?: boolean;
    summary?: string;
    details?: Record<string, unknown>;
    refreshInspector?: boolean;
    refreshLibrary?: boolean;
    toastTone?: ToastTone;
  });

  static ok(summary: string, details?: Record<string, unknown>): ActionOutcome;
  static info(summary: string, details?: Record<string, unknown>): ActionOutcome;
  static warn(summary: string, details?: Record<string, unknown>): ActionOutcome;
  refreshInspector(flag?: boolean): this;
  refreshLibrary(flag?: boolean): this;
  withDetails(details: Record<string, unknown>): this;
  withTone(tone: ToastTone): this;
  toRpcObject(): Record<string, unknown>;
}

export class HostClient {
  call<T = unknown>(method: string, params?: Record<string, unknown>): Promise<T>;
  notify(method: string, params?: Record<string, unknown>): void;
  hostInfo(): Promise<HostInfo>;
  reportProgress(message: string, percent?: number): void;
  log(level: 'debug' | 'info' | 'warn' | 'error', message: string): void;
  getAssetDetails(assetIds: string[]): Promise<AssetDetail[]>;
  queryAssets(params?: AssetQueryParams): Promise<AssetQueryResult>;
  listFolders(): Promise<FolderNode[]>;
  listTags(): Promise<TagInfo[]>;
  updateAssetMeta(assetIds: string[], patch?: AssetMetaPatch): Promise<number>;
  assignFolders(assetIds: string[], folderIds: string[], mode?: 'add' | 'replace' | 'remove'): Promise<number>;
  createFolder(name: string, parentId?: string | null): Promise<{ id: string; parentId: string | null; name: string; path: string }>;
  setAssetMeta(assetId: string, entries: MetaEntryInput[]): Promise<number>;
  listAssetMeta(assetId: string): Promise<AssetMetaItem[]>;
  deleteAssetMeta(assetId: string, metaKeys?: string[]): Promise<number>;
  kvGet<T = unknown>(key: string, defaultValue?: T | null): Promise<T | null>;
  kvSet(key: string, value: unknown): Promise<boolean>;
  kvDelete(key: string): Promise<boolean>;
  kvList(): Promise<KvEntry[]>;
  magickStatus(): Promise<MagickStatus>;
  configureMagick(params?: { userPath?: string; maxConcurrency?: number }): Promise<MagickStatus>;
  mediaProbe(params: { assetId?: string; sourcePath?: string }): Promise<MediaProbeInfo>;
  mediaExtractColors(params: { assetId?: string; sourcePath?: string }): Promise<PaletteSwatch[]>;
  mediaExportImage(params: MediaExportParams): Promise<MediaExportResult>;
}

export interface ActionContext {
  readonly pluginId: string;
  readonly actionId: string;
  readonly assetIds: string[];
  readonly placement: string | null;
  readonly currentFolderId: string | null;
  readonly pluginDir: string;
  readonly dataDir: string | null;
  readonly readOnly: boolean;
  readonly settings: Record<string, unknown>;
  readonly options: Record<string, unknown>;
  readonly host: HostClient;
  setting<T = unknown>(key: string, fallback?: T): T;
}

export type ActionHandler = (
  ctx: ActionContext
) => Promise<ActionOutcome | Record<string, unknown> | string | void> | ActionOutcome | Record<string, unknown> | string | void;

export class MiaoPlugin {
  action(actionId: string, handler: ActionHandler): this;
  defaultAction(handler: ActionHandler): this;
  run(input?: NodeJS.ReadableStream, output?: NodeJS.WritableStream): Promise<void>;
}
