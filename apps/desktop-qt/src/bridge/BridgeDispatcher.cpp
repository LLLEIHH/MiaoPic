#include "bridge/BridgeDispatcher.h"

#include <QCoreApplication>
#include <QMetaObject>
#include <QMutexLocker>

#include <mutex>

namespace miaopic {

namespace {

std::atomic<uint64_t>& globalNextRequestId() {
    static std::atomic<uint64_t> s_nextId{1};
    return s_nextId;
}

std::mutex& liveDispatcherMutex() {
    static std::mutex s_mutex;
    return s_mutex;
}

template <typename SharedStatePtr>
QHash<const void*, SharedStatePtr>& liveDispatchers() {
    static QHash<const void*, SharedStatePtr> s_map;
    return s_map;
}

}  // namespace

BridgeDispatcher::BridgeDispatcher(QObject* parent)
    : QObject(parent), m_state(std::make_shared<SharedState>()) {
    m_state->owner = this;
    std::lock_guard<std::mutex> lock(liveDispatcherMutex());
    liveDispatchers<std::shared_ptr<SharedState>>().insert(this, m_state);
}

BridgeDispatcher::~BridgeDispatcher() {
    {
        std::lock_guard<std::mutex> lock(liveDispatcherMutex());
        liveDispatchers<std::shared_ptr<SharedState>>().remove(this);
    }
    if (m_state) {
        m_state->alive.store(false, std::memory_order_release);
    }
    clearPending();
}

uint64_t BridgeDispatcher::registerRequest(ResponseHandler handler) {
    const uint64_t id = globalNextRequestId().fetch_add(1, std::memory_order_relaxed);
    if (!m_state) {
        return id;
    }
    QMutexLocker locker(&m_state->mutex);
    m_state->pending.insert(id, std::move(handler));
    return id;
}

void BridgeDispatcher::cancelRequest(uint64_t requestId) {
    if (!m_state) {
        return;
    }
    QMutexLocker locker(&m_state->mutex);
    m_state->pending.remove(requestId);
}

void BridgeDispatcher::clearPending() {
    if (!m_state) {
        return;
    }
    QMutexLocker locker(&m_state->mutex);
    m_state->pending.clear();
}

void BridgeDispatcher::onAsyncResult(uint64_t requestId, MiaoFfiResult rawResult, void* userData) {
    // 无论后续派发是否成功，均在此立即接管并释放 Rust 堆字符串，杜绝泄漏。
    FfiCallResult result = FfiCallResult::takeRaw(rawResult);
    if (userData == nullptr) {
        return;
    }

    // 严禁直接解引用 `userData`：通过进程级存活映射查表获取 `shared_ptr<SharedState>`，
    // 避免引擎 shutdown 3 秒超时后延迟返回的 Tokio 任务触发 UAF。
    std::shared_ptr<SharedState> state;
    {
        std::lock_guard<std::mutex> lock(liveDispatcherMutex());
        const auto& map = liveDispatchers<std::shared_ptr<SharedState>>();
        auto it = map.constFind(userData);
        if (it != map.constEnd()) {
            state = it.value();
        }
    }
    if (!state || !state->alive.load(std::memory_order_acquire)) {
        return;
    }

    QObject* app = QCoreApplication::instance();
    if (app == nullptr) {
        return;
    }
    QMetaObject::invokeMethod(
        app,
        [state = std::move(state), requestId, res = std::move(result)]() {
            deliverOnOwnerThread(state, requestId, res);
        },
        Qt::QueuedConnection);
}

void BridgeDispatcher::deliverOnOwnerThread(const std::shared_ptr<SharedState>& state,
                                            uint64_t requestId, const FfiCallResult& result) {
    if (!state || !state->alive.load(std::memory_order_acquire) || !state->owner) {
        return;
    }
    ResponseHandler handler;
    {
        QMutexLocker locker(&state->mutex);
        auto it = state->pending.find(requestId);
        if (it != state->pending.end()) {
            handler = std::move(it.value());
            state->pending.erase(it);
        }
    }

    if (handler) {
        handler(result);
    }
}

}  // namespace miaopic
