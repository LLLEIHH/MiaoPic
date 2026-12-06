//! MiaoPic v3 Rust 插件动作路由器与上下文封装。

use std::collections::HashMap;
use std::env;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;

use serde::Deserialize;
use serde_json::Value;

use crate::client::HostClient;
use crate::types::{ActionOutcome, SdkError, RPC_ERR_INVALID_PARAMS, RPC_ERR_METHOD_NOT_FOUND};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActionRunParams {
    plugin_id: String,
    action_id: String,
    #[serde(default)]
    asset_ids: Vec<String>,
    #[serde(default)]
    placement: Option<String>,
    #[serde(default)]
    current_folder_id: Option<String>,
    #[serde(default)]
    settings: Value,
    #[serde(default)]
    options: Value,
}

/// 传入每个动作回调的执行上下文。
pub struct ActionContext<'a, R: BufRead = io::BufReader<io::Stdin>, W: Write = io::Stdout> {
    pub plugin_id: String,
    pub action_id: String,
    pub asset_ids: Vec<String>,
    pub placement: Option<String>,
    pub current_folder_id: Option<String>,
    pub settings: Value,
    pub options: Value,
    pub host: &'a mut HostClient<R, W>,
}

impl<R: BufRead, W: Write> ActionContext<'_, R, W> {
    pub fn plugin_dir(&self) -> PathBuf {
        env::var("MIAOPIC_PLUGIN_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| env::current_dir().unwrap_or_default())
    }

    pub fn data_dir(&self) -> Option<PathBuf> {
        env::var("MIAOPIC_PLUGIN_DATA_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
    }

    pub fn is_read_only(&self) -> bool {
        env::var("MIAOPIC_READ_ONLY").ok().as_deref() == Some("1")
    }

    pub fn setting_str(&self, key: &str) -> Option<&str> {
        self.settings.get(key).and_then(Value::as_str)
    }

    pub fn setting_bool(&self, key: &str) -> Option<bool> {
        self.settings.get(key).and_then(Value::as_bool)
    }

    pub fn setting_f64(&self, key: &str) -> Option<f64> {
        self.settings.get(key).and_then(Value::as_f64)
    }

    pub fn setting_i64(&self, key: &str) -> Option<i64> {
        self.settings.get(key).and_then(Value::as_i64)
    }
}

type BoxedHandler<R, W> =
    Box<dyn Fn(&mut ActionContext<'_, R, W>) -> Result<ActionOutcome, SdkError>>;

/// 声明式插件动作路由运行器。
pub struct PluginApp<R: BufRead = io::BufReader<io::Stdin>, W: Write = io::Stdout> {
    handlers: HashMap<String, BoxedHandler<R, W>>,
    fallback: Option<BoxedHandler<R, W>>,
}

impl Default for PluginApp<io::BufReader<io::Stdin>, io::Stdout> {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginApp<io::BufReader<io::Stdin>, io::Stdout> {
    pub fn new() -> Self {
        Self::with_io_types()
    }

    /// 启动标准 stdio Sidecar 会话并处理宿主发来的 `action.run` 请求。
    pub fn run(self) {
        let mut client = HostClient::stdio();
        if let Err(err) = self.dispatch_once(&mut client) {
            eprintln!("miaopic-plugin-sdk 致命错误: {err}");
            std::process::exit(2);
        }
    }
}

impl<R: BufRead, W: Write> PluginApp<R, W> {
    pub fn with_io_types() -> Self {
        Self {
            handlers: HashMap::new(),
            fallback: None,
        }
    }

    /// 注册指定 `actionId` 的处理闭包。
    pub fn action<F>(mut self, action_id: impl Into<String>, handler: F) -> Self
    where
        F: Fn(&mut ActionContext<'_, R, W>) -> Result<ActionOutcome, SdkError> + 'static,
    {
        self.handlers.insert(action_id.into(), Box::new(handler));
        self
    }

    /// 注册兜底动作处理器（当未匹配精确 `actionId` 时调用）。
    pub fn default_action<F>(mut self, handler: F) -> Self
    where
        F: Fn(&mut ActionContext<'_, R, W>) -> Result<ActionOutcome, SdkError> + 'static,
    {
        self.fallback = Some(Box::new(handler));
        self
    }

    /// 在外部持有 `HostClient` 时直接执行一次调度（便于测试取回输出缓冲）。
    pub fn dispatch_with_client(&self, client: &mut HostClient<R, W>) -> Result<(), SdkError> {
        self.dispatch_once(client)
    }

    fn dispatch_once(&self, client: &mut HostClient<R, W>) -> Result<(), SdkError> {
        let req = client.read_initial_request()?;
        if req.method != "action.run" {
            client.send_error(
                req.id,
                RPC_ERR_METHOD_NOT_FOUND,
                &format!("不支持的方法: {}", req.method),
            )?;
            return Ok(());
        }
        let params: ActionRunParams = match serde_json::from_value(req.params) {
            Ok(p) => p,
            Err(e) => {
                client.send_error(req.id, RPC_ERR_INVALID_PARAMS, &format!("参数格式错误: {e}"))?;
                return Ok(());
            }
        };

        let Some(handler) = self
            .handlers
            .get(&params.action_id)
            .or(self.fallback.as_ref())
        else {
            client.send_error(
                req.id,
                RPC_ERR_METHOD_NOT_FOUND,
                &format!("未注册动作: {}", params.action_id),
            )?;
            return Ok(());
        };

        let mut ctx = ActionContext {
            plugin_id: params.plugin_id,
            action_id: params.action_id,
            asset_ids: params.asset_ids,
            placement: params.placement,
            current_folder_id: params.current_folder_id,
            settings: params.settings,
            options: params.options,
            host: client,
        };

        match handler(&mut ctx) {
            Ok(outcome) => ctx.host.send_action_ok(req.id, &outcome)?,
            Err(err) => ctx.host.send_error(req.id, err.code, &err.message)?,
        }
        Ok(())
    }
}
