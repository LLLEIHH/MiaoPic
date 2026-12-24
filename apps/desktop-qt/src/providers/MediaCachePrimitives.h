#pragma once

#include <QHash>
#include <QList>
#include <QString>

#include <algorithm>
#include <atomic>
#include <cstdint>
#include <memory>
#include <mutex>
#include <utility>
#include <vector>

namespace miaopic {

/// 条目数与总字节数双上限约束的通用 LRU 缓存（由调用方持有外部互斥锁）。
template <typename Key, typename Value, typename BytesFn>
class ByteBoundedLruCache {
public:
    ByteBoundedLruCache(qsizetype maxEntries, int64_t maxBytes, BytesFn bytesOf = BytesFn{})
        : m_maxEntries(maxEntries), m_maxBytes(maxBytes), m_bytesOf(std::move(bytesOf)) {}

    void insert(const Key& key, const Value& value) {
        erase(key);
        const int64_t bytes = m_bytesOf(value);
        if (bytes > m_maxBytes) return;
        m_map.insert(key, value);
        m_order.append(key);
        m_bytes += bytes;
        while (!m_order.isEmpty() && (m_order.size() > m_maxEntries || m_bytes > m_maxBytes)) {
            if (const auto it = m_map.find(m_order.takeFirst()); it != m_map.end()) {
                m_bytes -= m_bytesOf(it.value());
                m_map.erase(it);
            }
        }
        m_bytes = std::max<int64_t>(0, m_bytes);
    }

    [[nodiscard]] bool lookup(const Key& key, Value* outValue) {
        const auto it = m_map.constFind(key);
        if (it == m_map.constEnd()) return false;
        if (outValue != nullptr) *outValue = it.value();
        m_order.removeAll(key);
        m_order.append(key);
        return true;
    }

    [[nodiscard]] bool contains(const Key& key) const { return m_map.contains(key); }
    [[nodiscard]] int64_t totalBytes() const noexcept { return m_bytes; }

    bool evictOldest() {
        while (!m_order.isEmpty()) {
            if (const auto it = m_map.find(m_order.takeFirst()); it != m_map.end()) {
                m_bytes = std::max<int64_t>(0, m_bytes - m_bytesOf(it.value()));
                m_map.erase(it);
                return true;
            }
        }
        return false;
    }

    void erase(const Key& key) {
        if (const auto it = m_map.find(key); it != m_map.end()) {
            m_bytes -= m_bytesOf(it.value());
            m_map.erase(it);
            m_order.removeAll(key);
            m_bytes = std::max<int64_t>(0, m_bytes);
        }
    }

    template <typename Pred>
    void eraseIf(Pred&& pred) {
        for (auto it = m_map.begin(); it != m_map.end();) {
            if (pred(it.key())) {
                m_bytes -= m_bytesOf(it.value());
                m_order.removeAll(it.key());
                it = m_map.erase(it);
            } else {
                ++it;
            }
        }
        m_bytes = std::max<int64_t>(0, m_bytes);
    }

    void clear() {
        m_map.clear();
        m_order.clear();
        m_bytes = 0;
    }

private:
    qsizetype m_maxEntries = 0;
    int64_t m_maxBytes = 0;
    BytesFn m_bytesOf;
    QHash<Key, Value> m_map;
    QList<Key> m_order;
    int64_t m_bytes = 0;
};

/// 线程安全非阻塞 Singleflight 合流器：合并同键并发请求并支持独立取消与全员取消自动中止底层任务。
template <typename Waiter>
class SingleflightMap {
public:
    template <typename NextIdFn, typename CancelNotifyFn>
    [[nodiscard]] bool joinOrStart(const QString& key, Waiter waiter, NextIdFn&& nextId,
                                   uint64_t* outTaskId,
                                   std::shared_ptr<std::atomic_bool>* outTaskCancelled,
                                   CancelNotifyFn&& notifyReplaced) {
        std::shared_ptr<Flight> replaced;
        {
            std::lock_guard<std::mutex> guard(m_mutex);
            if (auto it = m_flights.find(key); it != m_flights.end() && it.value()) {
                if (!it.value()->taskCancelled->load(std::memory_order_relaxed)) {
                    it.value()->waiters.push_back(std::move(waiter));
                    if (outTaskId) *outTaskId = it.value()->taskId;
                    if (outTaskCancelled) *outTaskCancelled = it.value()->taskCancelled;
                    return false;
                }
                replaced = std::move(it.value());
            }
            auto flight = std::make_shared<Flight>(
                Flight{nextId(), std::make_shared<std::atomic_bool>(false), {}});
            flight->waiters.push_back(std::move(waiter));
            m_flights.insert(key, flight);
            if (outTaskId) *outTaskId = flight->taskId;
            if (outTaskCancelled) *outTaskCancelled = flight->taskCancelled;
        }
        if (replaced) {
            for (auto& w : replaced->waiters) {
                if (w.onDone) notifyReplaced(w);
            }
        }
        return true;
    }

    template <typename DeliverFn, typename CancelNotifyFn>
    void finish(const QString& key, uint64_t taskId, DeliverFn&& deliver,
                CancelNotifyFn&& notifyCancelled) {
        std::shared_ptr<Flight> flight;
        {
            std::lock_guard<std::mutex> guard(m_mutex);
            if (auto it = m_flights.find(key);
                it != m_flights.end() && it.value() && it.value()->taskId == taskId) {
                flight = std::move(it.value());
                m_flights.erase(it);
            }
        }
        if (!flight) return;
        for (auto& w : flight->waiters) {
            if (!w.onDone) continue;
            if (w.cancelled && w.cancelled->load(std::memory_order_relaxed)) {
                notifyCancelled(w);
            } else {
                deliver(w);
            }
        }
    }

    void cancelWaiter(const QString& key, const std::shared_ptr<std::atomic_bool>& waiterFlag,
                      void (*cancelFfi)(uint64_t)) {
        if (waiterFlag) waiterFlag->store(true, std::memory_order_relaxed);
        if (key.isEmpty()) return;
        uint64_t cancelTaskId = 0;
        {
            std::lock_guard<std::mutex> guard(m_mutex);
            const auto it = m_flights.find(key);
            if (it == m_flights.end() || !it.value()) return;
            const auto& flight = it.value();
            const bool anyActive = std::any_of(
                flight->waiters.begin(), flight->waiters.end(), [](const Waiter& w) {
                    return !w.cancelled || !w.cancelled->load(std::memory_order_relaxed);
                });
            if (!anyActive && !flight->taskCancelled->exchange(true, std::memory_order_relaxed)) {
                cancelTaskId = flight->taskId;
            }
        }
        if (cancelTaskId != 0) cancelFfi(cancelTaskId);
    }

    template <typename CancelNotifyFn>
    void drainAll(void (*cancelFfi)(uint64_t), CancelNotifyFn&& notifyCancelled) {
        QHash<QString, std::shared_ptr<Flight>> drained;
        std::vector<uint64_t> cancelIds;
        {
            std::lock_guard<std::mutex> guard(m_mutex);
            drained = std::move(m_flights);
            for (const auto& flight : drained) {
                if (flight && !flight->taskCancelled->exchange(true, std::memory_order_relaxed)) {
                    cancelIds.push_back(flight->taskId);
                }
            }
        }
        for (uint64_t tid : cancelIds) {
            if (tid != 0) cancelFfi(tid);
        }
        for (const auto& flight : drained) {
            if (!flight) continue;
            for (auto& w : flight->waiters) {
                if (w.onDone) notifyCancelled(w);
            }
        }
    }

private:
    struct Flight {
        uint64_t taskId = 0;
        std::shared_ptr<std::atomic_bool> taskCancelled;
        std::vector<Waiter> waiters;
    };

    mutable std::mutex m_mutex;
    QHash<QString, std::shared_ptr<Flight>> m_flights;
};

}  // namespace miaopic
