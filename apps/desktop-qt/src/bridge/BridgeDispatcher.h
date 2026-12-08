#pragma once

#include <QHash>
#include <QMutex>
#include <QObject>
#include <QPointer>

#include <atomic>
#include <cstdint>
#include <functional>
#include <memory>
#include <utility>

#include "bridge/EngineHandle.h"

namespace miaopic {

/// 跨线程异步回调派发器。
///
/// Rust Tokio 工作线程通过静态 C 回调 `onAsyncResult` 交付结果，
/// 本类立即在工作线程完成结果拷贝并释放 Rust 内存，随后经由共享存活状态与
/// `QCoreApplication::instance()` 的 `Qt::QueuedConnection` 安全切回 GUI 主线程执行响应回调。
class BridgeDispatcher final : public QObject {
    Q_OBJECT

public:
    using ResponseHandler = std::function<void(const FfiCallResult&)>;

    explicit BridgeDispatcher(QObject* parent = nullptr);
    ~BridgeDispatcher() override;

    /// 注册一个待完成请求并返回全局单调递增 requestId。
    uint64_t registerRequest(ResponseHandler handler);

    /// 带 `QPointer` 自动存活守护的请求注册：若接收方 QObject 在回调到达前析构，则自动忽略回调。
    template <typename Receiver, typename Fn>
    uint64_t registerRequest(Receiver* receiver, Fn&& handler) {
        QPointer<Receiver> guard(receiver);
        return registerRequest(
            [guard, fn = std::forward<Fn>(handler)](const FfiCallResult& res) mutable {
                if (guard) {
                    fn(res);
                }
            });
    }

    /// 取消已注册但未提交或需放弃的请求。
    void cancelRequest(uint64_t requestId);

    /// 清空全部挂起请求（应在 `EngineHandle::shutdown()` 之后调用）。
    void clearPending();

    /// 供 Rust FFI 调用的静态 C ABI 回调跳板（在 Tokio 工作线程执行）。
    static void onAsyncResult(uint64_t requestId, MiaoFfiResult rawResult, void* userData);

private:
    struct SharedState {
        std::atomic<bool> alive{true};
        QPointer<BridgeDispatcher> owner;
        QMutex mutex;
        QHash<uint64_t, ResponseHandler> pending;
    };

    static void deliverOnOwnerThread(const std::shared_ptr<SharedState>& state, uint64_t requestId,
                                     const FfiCallResult& result);

    std::shared_ptr<SharedState> m_state;
};

}  // namespace miaopic
