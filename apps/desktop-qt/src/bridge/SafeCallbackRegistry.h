#pragma once

#include <QCoreApplication>
#include <QHash>
#include <QMetaObject>
#include <QObject>
#include <QPointer>

#include <atomic>
#include <cstdint>
#include <memory>
#include <mutex>
#include <utility>

namespace miaopic {

/// 跨 FFI C 回调的安全生命周期句柄（消除裸 `void* userData` 在引擎关闭超时后的 UAF 与 ABA 风险）。
///
/// 句柄内部仅把单调递增的 `uint64_t` 令牌编码到 `void* userData` 中传给 Rust；
/// C 静态回调不会解引用该指针，而是通过进程级锁表查回共享存活门控 `Gate`，
/// 再把回调安全投递到 `QCoreApplication::instance()`（GUI 主线程）并在主线程内检查 `QPointer`。
class SafeEventHandle final {
public:
    struct Gate {
        std::atomic<bool> alive{true};
        QPointer<QObject> target;
    };

    SafeEventHandle() = default;
    ~SafeEventHandle() { invalidate(); }

    SafeEventHandle(const SafeEventHandle&) = delete;
    SafeEventHandle& operator=(const SafeEventHandle&) = delete;

    void bind(QObject* target) {
        invalidate();
        if (target == nullptr) {
            return;
        }
        auto gate = std::make_shared<Gate>();
        gate->target = target;
        const uint64_t id = nextId();
        {
            std::lock_guard<std::mutex> lock(registryMutex());
            registryMap().insert(id, gate);
        }
        m_id = id;
        m_gate = std::move(gate);
    }

    void invalidate() {
        if (m_gate) {
            m_gate->alive.store(false, std::memory_order_release);
            m_gate.reset();
        }
        if (m_id != 0) {
            std::lock_guard<std::mutex> lock(registryMutex());
            registryMap().remove(m_id);
            m_id = 0;
        }
    }

    [[nodiscard]] void* asUserData() const noexcept {
        return reinterpret_cast<void*>(static_cast<uintptr_t>(m_id));
    }

    [[nodiscard]] bool isBound() const noexcept { return m_id != 0 && m_gate != nullptr; }

    /// 在任意工作线程安全投递事件到 GUI 主线程；若宿主已销毁则静默丢弃，零悬垂访问。
    template <typename Target, typename Fn>
    static bool postToGui(void* userData, Fn&& fn) {
        const uint64_t id = static_cast<uint64_t>(reinterpret_cast<uintptr_t>(userData));
        if (id == 0) {
            return false;
        }
        std::shared_ptr<Gate> gate;
        {
            std::lock_guard<std::mutex> lock(registryMutex());
            auto it = registryMap().constFind(id);
            if (it == registryMap().constEnd()) {
                return false;
            }
            gate = it.value();
        }
        if (!gate || !gate->alive.load(std::memory_order_acquire)) {
            return false;
        }
        QObject* dispatcher = QCoreApplication::instance();
        if (dispatcher == nullptr) {
            return false;
        }
        QMetaObject::invokeMethod(
            dispatcher,
            [gate = std::move(gate), callback = std::forward<Fn>(fn)]() mutable {
                if (!gate || !gate->alive.load(std::memory_order_acquire) || !gate->target) {
                    return;
                }
                if (auto* typed = qobject_cast<Target*>(gate->target.data())) {
                    callback(typed);
                }
            },
            Qt::QueuedConnection);
        return true;
    }

private:
    static uint64_t nextId() noexcept {
        static std::atomic<uint64_t> s_nextId{1};
        return s_nextId.fetch_add(1, std::memory_order_relaxed);
    }

    static std::mutex& registryMutex() {
        // 永生堆单例，防止进程退出期静态析构顺序与滞留后台线程竞态 UAF
        static auto* s_mutex = new std::mutex();
        return *s_mutex;
    }

    static QHash<uint64_t, std::shared_ptr<Gate>>& registryMap() {
        static auto* s_map = new QHash<uint64_t, std::shared_ptr<Gate>>();
        return *s_map;
    }

    uint64_t m_id = 0;
    std::shared_ptr<Gate> m_gate;
};

}  // namespace miaopic
