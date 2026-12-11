#pragma once

#include <QHash>
#include <QMutex>
#include <QObject>
#include <QPointer>

#include <cstdint>
#include <functional>
#include <utility>

#include "bridge/EngineHandle.h"
#include "bridge/SafeCallbackRegistry.h"

namespace miaopic {

/// 跨线程异步回调派发器（复用 `SafeEventHandle` 单调令牌门控，彻底消除 UAF 与 ABA）。
class BridgeDispatcher final : public QObject {
    Q_OBJECT

public:
    using ResponseHandler = std::function<void(const FfiCallResult&)>;

    explicit BridgeDispatcher(QObject* parent = nullptr);
    ~BridgeDispatcher() override;

    uint64_t registerRequest(ResponseHandler handler);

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

    void cancelRequest(uint64_t requestId);
    void clearPending();

    [[nodiscard]] void* callbackToken() const noexcept { return m_eventHandle.asUserData(); }

    static void onAsyncResult(uint64_t requestId, MiaoFfiResult rawResult, void* userData) noexcept;

private:
    void deliverOnOwnerThread(uint64_t requestId, const FfiCallResult& result);

    SafeEventHandle m_eventHandle;
    QMutex m_mutex;
    QHash<uint64_t, ResponseHandler> m_pending;
};

}  // namespace miaopic
