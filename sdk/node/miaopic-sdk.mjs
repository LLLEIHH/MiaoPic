/**
 * MiaoPic v3 Official Node.js Plugin SDK (zero external dependencies, Node 18+ ESM).
 *
 * Speaks MiaoPic Sidecar NDJSON JSON-RPC 2.0 over stdin/stdout.
 * Bundle this single file alongside your `index.mjs` or import it directly.
 */

import readline from 'node:readline';

export const JSONRPC_VERSION = '2.0';

export const RPC_ERR_PARSE = -32700;
export const RPC_ERR_INVALID_REQUEST = -32600;
export const RPC_ERR_METHOD_NOT_FOUND = -32601;
export const RPC_ERR_INVALID_PARAMS = -32602;
export const RPC_ERR_INTERNAL = -32603;
export const RPC_ERR_PERMISSION_DENIED = -32003;
export const RPC_ERR_READ_ONLY = -32004;
export const RPC_ERR_CANCELLED = -32005;
export const RPC_ERR_NOT_FOUND = -32006;
export const RPC_ERR_IO = -32007;

export class HostRpcError extends Error {
  constructor(code, message) {
    super(`Host RPC Error (${code}): ${message}`);
    this.name = 'HostRpcError';
    this.code = code;
    this.rpcMessage = message;
  }
}

export const MetaEntry = {
  text(metaKey, metaValue) {
    return { metaKey, metaValue: String(metaValue), numValue: null };
  },
  number(metaKey, value, label) {
    const num = Number(value);
    const finite = Number.isFinite(num) ? num : null;
    return {
      metaKey,
      metaValue: label !== undefined ? String(label) : String(finite ?? value),
      numValue: finite,
    };
  },
};

export class ActionOutcome {
  constructor({
    ok = true,
    summary = '',
    details = {},
    refreshInspector = false,
    refreshLibrary = false,
    toastTone = undefined,
  } = {}) {
    this.ok = ok;
    this.summary = summary;
    this.details = details;
    this.refreshInspectorFlag = refreshInspector;
    this.refreshLibraryFlag = refreshLibrary;
    this.toastTone = toastTone;
  }

  static ok(summary, details = {}) {
    return new ActionOutcome({ ok: true, summary, details });
  }

  static info(summary, details = {}) {
    return new ActionOutcome({ ok: true, summary, details, toastTone: 'info' });
  }

  static warn(summary, details = {}) {
    return new ActionOutcome({ ok: true, summary, details, toastTone: 'warning' });
  }

  refreshInspector(flag = true) {
    this.refreshInspectorFlag = Boolean(flag);
    return this;
  }

  refreshLibrary(flag = true) {
    this.refreshLibraryFlag = Boolean(flag);
    return this;
  }

  withDetails(details) {
    this.details = details;
    return this;
  }

  withTone(tone) {
    this.toastTone = tone;
    return this;
  }

  toRpcObject() {
    const out = {
      ok: this.ok,
      summary: this.summary,
      details: this.details,
      refreshInspector: this.refreshInspectorFlag,
      refreshLibrary: this.refreshLibraryFlag,
    };
    if (this.toastTone) out.toastTone = this.toastTone;
    return out;
  }
}

class LineQueue {
  constructor(input) {
    this.lines = [];
    this.waiters = [];
    this.closed = false;
    this.rl = readline.createInterface({ input, crlfDelay: Infinity });
    this.rl.on('line', (line) => {
      if (this.waiters.length > 0) {
        const resolve = this.waiters.shift();
        resolve(line);
      } else {
        this.lines.push(line);
      }
    });
    this.rl.on('close', () => {
      this.closed = true;
      while (this.waiters.length > 0) {
        const resolve = this.waiters.shift();
        resolve(null);
      }
    });
  }

  nextLine() {
    if (this.lines.length > 0) {
      return Promise.resolve(this.lines.shift());
    }
    if (this.closed) {
      return Promise.resolve(null);
    }
    return new Promise((resolve) => this.waiters.push(resolve));
  }

  close() {
    this.rl.close();
  }
}

export class HostClient {
  constructor(lineQueue, output) {
    this._queue = lineQueue;
    this._output = output;
    this._nextId = 100;
    this._pending = new Map();
    this._pumping = false;
  }

  _writeFrame(obj) {
    this._output.write(`${JSON.stringify(obj)}\n`);
  }

  _rejectAllPending(err) {
    const entries = [...this._pending.values()];
    this._pending.clear();
    for (const waiter of entries) {
      waiter.reject(err);
    }
  }

  _ensurePump() {
    if (this._pumping) return;
    this._pumping = true;
    (async () => {
      try {
        while (this._pending.size > 0) {
          const raw = await this._queue.nextLine();
          if (raw === null) {
            this._rejectAllPending(
              new HostRpcError(RPC_ERR_INTERNAL, '宿主管道在等待响应时提前关闭')
            );
            break;
          }
          const trimmed = raw.trim();
          if (!trimmed) continue;
          let resp;
          try {
            resp = JSON.parse(trimmed);
          } catch (parseErr) {
            this._rejectAllPending(
              new HostRpcError(
                RPC_ERR_PARSE,
                `解析宿主响应帧失败: ${String(parseErr?.message ?? parseErr)}`
              )
            );
            break;
          }
          const respId = resp?.id;
          const waiter = this._pending.get(respId);
          if (!waiter) {
            // 若仅存在单个待决请求但 id 不匹配，立即拒绝以避免永久挂起
            if (this._pending.size === 1) {
              const [[expectedId, single]] = this._pending.entries();
              this._pending.delete(expectedId);
              single.reject(
                new HostRpcError(
                  RPC_ERR_INTERNAL,
                  `宿主响应 id 不匹配: expected ${expectedId}, got ${respId}`
                )
              );
            }
            continue;
          }
          this._pending.delete(respId);
          if (resp.error) {
            waiter.reject(
              new HostRpcError(resp.error.code ?? RPC_ERR_INTERNAL, resp.error.message ?? '')
            );
          } else {
            waiter.resolve(resp.result);
          }
        }
      } catch (err) {
        this._rejectAllPending(
          err instanceof HostRpcError
            ? err
            : new HostRpcError(RPC_ERR_INTERNAL, String(err?.message ?? err))
        );
      } finally {
        this._pumping = false;
        if (this._pending.size > 0 && !this._queue.closed) {
          this._ensurePump();
        }
      }
    })();
  }

  call(method, params = {}) {
    const id = this._nextId++;
    return new Promise((resolve, reject) => {
      this._pending.set(id, { resolve, reject });
      try {
        this._writeFrame({ jsonrpc: JSONRPC_VERSION, id, method, params });
      } catch (err) {
        this._pending.delete(id);
        reject(err);
        return;
      }
      this._ensurePump();
    });
  }

  notify(method, params = {}) {
    this._writeFrame({ jsonrpc: JSONRPC_VERSION, method, params });
  }

  hostInfo() {
    return this.call('host.info', {});
  }

  reportProgress(message, percent) {
    const params = { message: String(message) };
    if (typeof percent === 'number' && Number.isFinite(percent)) {
      params.percent = Math.max(0, Math.min(100, percent));
    }
    this.notify('host.progress', params);
  }

  log(level, message) {
    this.notify('host.log', { level, message: String(message) });
  }

  async getAssetDetails(assetIds) {
    if (!assetIds || assetIds.length === 0) return [];
    const res = await this.call('library.getAssetDetails', { assetIds: [...assetIds] });
    return Array.isArray(res) ? res : [];
  }

  queryAssets(params = {}) {
    return this.call('library.queryAssets', params);
  }

  listFolders() {
    return this.call('library.listFolders', {});
  }

  listTags() {
    return this.call('library.listTags', {});
  }

  async updateAssetMeta(assetIds, patch = {}) {
    const res = await this.call('library.updateAssetMeta', {
      assetIds: [...assetIds],
      ...patch,
    });
    return res?.updated ?? 0;
  }

  async assignFolders(assetIds, folderIds, mode = 'add') {
    const res = await this.call('library.assignFolders', {
      assetIds: [...assetIds],
      folderIds: [...folderIds],
      mode,
    });
    return res?.affected ?? 0;
  }

  createFolder(name, parentId = null) {
    const params = { name };
    if (parentId) params.parentId = parentId;
    return this.call('library.createFolder', params);
  }

  async setAssetMeta(assetId, entries) {
    const res = await this.call('meta.setAssetMeta', { assetId, entries });
    return res?.written ?? 0;
  }

  listAssetMeta(assetId) {
    return this.call('meta.listAssetMeta', { assetId });
  }

  async deleteAssetMeta(assetId, metaKeys) {
    const params = { assetId };
    if (metaKeys) params.metaKeys = [...metaKeys];
    const res = await this.call('meta.deleteAssetMeta', params);
    return res?.deleted ?? 0;
  }

  async kvGet(key, defaultValue = null) {
    const val = await this.call('kv.get', { key });
    return val === null || val === undefined ? defaultValue : val;
  }

  async kvSet(key, value) {
    const res = await this.call('kv.set', { key, value });
    return Boolean(res?.ok ?? true);
  }

  async kvDelete(key) {
    const res = await this.call('kv.delete', { key });
    return Boolean(res?.deleted ?? false);
  }

  kvList() {
    return this.call('kv.list', {});
  }

  magickStatus() {
    return this.call('media.magickStatus', {});
  }

  configureMagick(params = {}) {
    return this.call('media.configureMagick', params);
  }

  mediaProbe(params) {
    return this.call('media.probe', params);
  }

  mediaExtractColors(params) {
    return this.call('media.extractColors', params);
  }

  mediaExportImage(params) {
    return this.call('media.exportImage', params);
  }
}

export class MiaoPlugin {
  constructor() {
    this._handlers = new Map();
    this._fallback = null;
  }

  action(actionId, handler) {
    this._handlers.set(actionId, handler);
    return this;
  }

  defaultAction(handler) {
    this._fallback = handler;
    return this;
  }

  async run(input = process.stdin, output = process.stdout) {
    const queue = new LineQueue(input);
    const client = new HostClient(queue, output);
    let reqId = null;
    let parsedReq = false;
    try {
      const raw = await queue.nextLine();
      if (raw === null) return;
      const req = JSON.parse(raw.trim());
      reqId = req.id ?? 1;
      parsedReq = true;

      if (req.method !== 'action.run') {
        client._writeFrame({
          jsonrpc: JSONRPC_VERSION,
          id: reqId,
          error: { code: RPC_ERR_METHOD_NOT_FOUND, message: `不支持的方法: ${req.method}` },
        });
        return;
      }

      const params = req.params ?? {};
      const actionId = String(params.actionId ?? '');
      const handler = this._handlers.get(actionId) ?? this._fallback;
      if (!handler) {
        client._writeFrame({
          jsonrpc: JSONRPC_VERSION,
          id: reqId,
          error: { code: RPC_ERR_METHOD_NOT_FOUND, message: `未注册动作: ${actionId}` },
        });
        return;
      }

      const settings = params.settings && typeof params.settings === 'object' ? params.settings : {};
      const options = params.options && typeof params.options === 'object' ? params.options : {};
      const ctx = {
        pluginId: String(params.pluginId ?? process.env.MIAOPIC_PLUGIN_ID ?? ''),
        actionId,
        assetIds: Array.isArray(params.assetIds) ? params.assetIds.map(String) : [],
        placement: params.placement ?? null,
        currentFolderId: params.currentFolderId ?? null,
        pluginDir: process.env.MIAOPIC_PLUGIN_DIR ?? process.cwd(),
        dataDir: process.env.MIAOPIC_PLUGIN_DATA_DIR ?? null,
        readOnly: process.env.MIAOPIC_READ_ONLY === '1',
        settings,
        options,
        host: client,
        setting(key, fallback = undefined) {
          return Object.prototype.hasOwnProperty.call(settings, key) ? settings[key] : fallback;
        },
      };

      const res = await handler(ctx);
      let payload;
      if (res instanceof ActionOutcome) {
        payload = res.toRpcObject();
      } else if (typeof res === 'string') {
        payload = ActionOutcome.ok(res).toRpcObject();
      } else if (res && typeof res === 'object') {
        payload = res;
      } else {
        payload = ActionOutcome.ok('动作执行完成').toRpcObject();
      }
      client._writeFrame({ jsonrpc: JSONRPC_VERSION, id: reqId, result: payload });
    } catch (err) {
      const code =
        err instanceof HostRpcError ? err.code : !parsedReq ? RPC_ERR_PARSE : -32000;
      const message = err instanceof HostRpcError ? err.rpcMessage : String(err?.message ?? err);
      client._writeFrame({
        jsonrpc: JSONRPC_VERSION,
        id: reqId,
        error: { code, message },
      });
    } finally {
      queue.close();
    }
  }
}
