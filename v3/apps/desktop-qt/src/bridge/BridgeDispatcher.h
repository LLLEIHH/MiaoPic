#pragma once

#include <QHash>
#include <QMutex>
#include <QObject>

#include <atomic>
#include <cstdint>
#include <functional>

#include "bridge/EngineHandle.h"

namespace miaopic {

/// 跨线程异步回调派发器。
///
/// Rust Tokio 工作线程通过静态 C 回调 `onAsyncResult` 交付结果，
/// 本类立即在工作线程完成结果拷贝并释放 Rust 内存，随后经 `Qt::QueuedConnection`
/// 安全切回所属 Qt 线程（GUI 主线程）执行响应回调并发射信号。
class BridgeDispatcher final : public QObject {
    Q_OBJECT

public:
    using ResponseHandler = std::function<void(const FfiCallResult&)>;

    explicit BridgeDispatcher(QObject* parent = nullptr);
    ~BridgeDispatcher() override;

    /// 注册一个待完成请求并返回唯一递增 requestId。
    uint64_t registerRequest(ResponseHandler handler);

    /// 取消已注册但未提交或需放弃的请求。
    void cancelRequest(uint64_t requestId);

    /// 清空全部挂起请求（应在 `EngineHandle::shutdown()` 之后调用）。
    void clearPending();

    /// 供 Rust FFI 调用的静态 C ABI 回调跳板（在 Tokio 工作线程执行）。
    static void onAsyncResult(uint64_t requestId, MiaoFfiResult rawResult, void* userData);

signals:
    void requestFinished(quint64 requestId, bool ok, const QString& codeStr,
                         const QString& message, const QString& payloadJson);

private:
    void deliverOnOwnerThread(uint64_t requestId, const FfiCallResult& result);

    std::atomic<uint64_t> m_nextId{1};
    QMutex m_mutex;
    QHash<uint64_t, ResponseHandler> m_pending;
};

}  // namespace miaopic
