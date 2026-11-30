//! 通知扩展（群机器人 webhook）。
//!
//! 订阅 rpi 的任务完成、错误、工具审批与 UI 提问事件，组装即时消息交互卡片
//! 后由后台线程通过 webhook 发送。处理器只入队，不阻塞宿主 fan-out。
#![forbid(unsafe_code)]

mod lifecycle;
mod notify;
mod settings;
mod template;

use rpi_plugin_sdk::PluginApi;

pub use lifecycle::rpi_plugin_shared_sessions_v1;

/// 单次注册的运行时绑定：宿主 API 副本与发送通道。
pub(crate) struct Registration {
    /// webhook 发送通道；事件处理器只入队，后台线程负责 HTTP。
    sender: Option<notify::Sender>,
}

/// 活跃注册表：owner 指针（宿主注册身份）→ Registration。
static REGISTRATIONS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<usize, std::sync::Arc<Registration>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

fn lookup(owner: *mut std::ffi::c_void) -> Option<std::sync::Arc<Registration>> {
    REGISTRATIONS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&(owner as usize))
        .cloned()
}

fn insert(owner: *mut std::ffi::c_void, registration: std::sync::Arc<Registration>) -> bool {
    let mut registrations = REGISTRATIONS.lock().unwrap_or_else(|p| p.into_inner());
    registrations.insert(owner as usize, registration).is_none()
}

fn remove(owner: *mut std::ffi::c_void) -> Option<std::sync::Arc<Registration>> {
    REGISTRATIONS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(&(owner as usize))
}

// 事件订阅清单由 notify 模块提供（宏生成的处理器不跨模块导出）。

/// 统一 C ABI 入口：解析配置、启动发送线程并订阅事件。
fn register(api: &PluginApi, cleanup: Option<lifecycle::Register>) -> i32 {
    let Some(register_event) = api.register_event_handler else {
        return 1;
    };
    let settings = settings::Settings::load();
    // 未配置 webhook 时静默降级：仍完成注册，处理器全部直接跳过。
    let sender = notify::Sender::start(settings);
    let registration = std::sync::Arc::new(Registration { sender });
    if !insert(api.user_data, registration) {
        return 1;
    }
    if let Some(cleanup) = cleanup {
        let rc = cleanup(begin_shutdown, finish_shutdown, api.user_data);
        if rc != 0 {
            remove(api.user_data);
            return rc;
        }
    }
    for (tag, handler) in notify::registrations() {
        if register_event(tag, handler, api.user_data) != 0 {
            remove(api.user_data);
            return 1;
        }
    }
    0
}

extern "C" fn begin_shutdown(owner: *mut std::ffi::c_void) {
    if let Some(registration) = lookup(owner) {
        if let Some(sender) = &registration.sender {
            sender.stop();
        }
    }
}

extern "C" fn finish_shutdown(owner: *mut std::ffi::c_void) -> i32 {
    if let Some(registration) = remove(owner) {
        if let Some(sender) = &registration.sender {
            sender.stop();
            sender.join();
        }
    }
    // 清理该注册的 assistant 正文缓存，避免跨注册驻留内存。
    notify::clear_cache_for_owner(owner as usize);
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn interactive_card_envelope_uses_msg_type() {
        let card = json!({"schema": "2.0"});
        let body = notify::envelope(&card).to_string();
        assert!(body.contains("\"msg_type\":\"interactive\""));
        assert!(body.contains("\"card\""));
    }
}
