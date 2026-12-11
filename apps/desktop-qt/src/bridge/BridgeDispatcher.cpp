#include "bridge/BridgeDispatcher.h"

#include <QMutexLocker>

#include <atomic>

namespace miaopic {

namespace {

std::atomic<uint64_t>& globalNextRequestId() {
    static std::atomic<uint64_t> s_nextId{1};
    return s_nextId;
}

}  // namespace

BridgeDispatcher::BridgeDispatcher(QObject* parent) : QObject(parent) {
    m_eventHandle.bind(this);
}

BridgeDispatcher::~BridgeDispatcher() {
    m_eventHandle.invalidate();
    clearPending();
}

uint64_t BridgeDispatcher::registerRequest(ResponseHandler handler) {
    const uint64_t id = globalNextRequestId().fetch_add(1, std::memory_order_relaxed);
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

void BridgeDispatcher::onAsyncResult(uint64_t requestId, MiaoFfiResult rawResult,
                                     void* userData) noexcept {
    try {
        FfiCallResult result = FfiCallResult::takeRaw(rawResult);
        SafeEventHandle::postToGui<BridgeDispatcher>(
            userData, [requestId, res = std::move(result)](BridgeDispatcher* self) {
                self->deliverOnOwnerThread(requestId, res);
            });
    } catch (...) {
        // 严禁任何 C++ 异常跨越 extern "C" 边界传播至 Rust 工作线程
    }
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
}

}  // namespace miaopic
