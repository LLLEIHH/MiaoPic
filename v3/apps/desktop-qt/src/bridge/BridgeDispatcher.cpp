#include "bridge/BridgeDispatcher.h"

#include <QMetaObject>
#include <QMutexLocker>

namespace miaopic {

BridgeDispatcher::BridgeDispatcher(QObject* parent) : QObject(parent) {}

BridgeDispatcher::~BridgeDispatcher() {
    clearPending();
}

uint64_t BridgeDispatcher::registerRequest(ResponseHandler handler) {
    const uint64_t id = m_nextId.fetch_add(1, std::memory_order_relaxed);
    QMutexLocker locker(&m_mutex);
    m_pending.insert(id, std::move(handler));
    return id;
}

void BridgeDispatcher::cancelRequest(uint64_t requestId) {
    QMutexLocker locker(&m_mutex);
    m_pending.remove(requestId);
}

void BridgeDispatcher::clearPending() {
    QMutexLocker locker(&m_mutex);
    m_pending.clear();
}

void BridgeDispatcher::onAsyncResult(uint64_t requestId, MiaoFfiResult rawResult, void* userData) {
    // 无论后续派发是否成功，均在此立即接管并释放 Rust 堆字符串，杜绝泄漏。
    FfiCallResult result = FfiCallResult::takeRaw(rawResult);
    if (userData == nullptr) {
        return;
    }

    auto* self = static_cast<BridgeDispatcher*>(userData);
    QMetaObject::invokeMethod(
        self,
        [self, requestId, res = std::move(result)]() {
            self->deliverOnOwnerThread(requestId, res);
        },
        Qt::QueuedConnection);
}

void BridgeDispatcher::deliverOnOwnerThread(uint64_t requestId, const FfiCallResult& result) {
    ResponseHandler handler;
    {
        QMutexLocker locker(&m_mutex);
        auto it = m_pending.find(requestId);
        if (it != m_pending.end()) {
            handler = std::move(it.value());
            m_pending.erase(it);
        }
    }

    if (handler) {
        handler(result);
    }

    emit requestFinished(static_cast<quint64>(requestId), result.isOk(), result.codeStr,
                         result.message, result.payloadJson);
}

}  // namespace miaopic
