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
#include <shared_mutex>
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
        ensureAppShutdownHook();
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

    /// 在任意工作线程安全投递事件到 GUI 主线程；若宿主已销毁或应用正在退出则静默丢弃，零悬垂访问。
    template <typename Target, typename Fn>
    static bool postToGui(void* userData, Fn&& fn) {
        if (QCoreApplication::closingDown() ||
            guiClosingFlag().load(std::memory_order_acquire)) {
            return false;
        }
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
        // 与退出钩子的独占写锁配对：防止滞留后台线程在 ~QCoreApplication 期间对已销毁实例调用 invokeMethod
        std::shared_lock<std::shared_mutex> appLock(appLifecycleMutex());
        if (QCoreApplication::closingDown() ||
            guiClosingFlag().load(std::memory_order_acquire)) {
            return false;
        }
        QCoreApplication* dispatcher = QCoreApplication::instance();
        if (dispatcher == nullptr) {
            return false;
        }
        return QMetaObject::invokeMethod(
            dispatcher,
            [gate = std::move(gate), callback = std::forward<Fn>(fn)]() mutable {
                if (QCoreApplication::closingDown() || !gate ||
                    !gate->alive.load(std::memory_order_acquire) || !gate->target) {
                    return;
                }
                if (auto* typed = qobject_cast<Target*>(gate->target.data())) {
                    callback(typed);
                }
            },
            Qt::QueuedConnection);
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

    static std::shared_mutex& appLifecycleMutex() {
        static auto* s_mutex = new std::shared_mutex();
        return *s_mutex;
    }

    static std::atomic<bool>& guiClosingFlag() {
        static auto* s_closing = new std::atomic<bool>(false);
        return *s_closing;
    }

    static QCoreApplication*& hookedApp() {
        static QCoreApplication* s_app = nullptr;
        return s_app;
    }

    static void onAppAboutToQuit() {
        std::unique_lock<std::shared_mutex> writeLock(appLifecycleMutex());
        guiClosingFlag().store(true, std::memory_order_release);
    }

    static void onAppPostRoutine() {
        std::unique_lock<std::shared_mutex> writeLock(appLifecycleMutex());
        guiClosingFlag().store(true, std::memory_order_release);
        hookedApp() = nullptr;
    }

    static void ensureAppShutdownHook() {
        QCoreApplication* app = QCoreApplication::instance();
        if (app == nullptr) {
            return;
        }
        if (QCoreApplication::closingDown()) {
            onAppAboutToQuit();
            return;
        }
        {
            std::shared_lock<std::shared_mutex> readLock(appLifecycleMutex());
            if (hookedApp() == app) {
                return;
            }
        }
        bool needHook = false;
        {
            std::unique_lock<std::shared_mutex> writeLock(appLifecycleMutex());
            if (hookedApp() != app) {
                hookedApp() = app;
                guiClosingFlag().store(QCoreApplication::closingDown(), std::memory_order_release);
                needHook = true;
            }
        }
        if (needHook) {
            QObject::connect(app, &QCoreApplication::aboutToQuit, app,
                             &SafeEventHandle::onAppAboutToQuit, Qt::DirectConnection);
            qAddPostRoutine(&SafeEventHandle::onAppPostRoutine);
        }
    }

    uint64_t m_id = 0;
    std::shared_ptr<Gate> m_gate;
};

}  // namespace miaopic
