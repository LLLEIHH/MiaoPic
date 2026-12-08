#pragma once

#include <QObject>
#include <QQmlEngine>
#include <QString>
#include <QThreadPool>
#include <QTimer>

#include <algorithm>
#include <atomic>

#include "bridge/SafeCallbackRegistry.h"
#include "providers/MediaImageProvider.h"
#include "providers/MediaRegistry.h"

namespace miaopic {

/// 零协议栈出图与本地缩略图缓存总控（QML 单例）。
///
/// 负责管理 `MediaRegistry`、后台预览解码线程池、Tier 2 ImageMagick 异步探测以及
/// Rust `ThumbEngine` 配置/统计/NAS L2.5 预热生命周期；不含图像解码业务逻辑。
class MediaLabController : public QObject {
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

    Q_PROPERTY(bool tier2Available READ tier2Available NOTIFY tier2Changed)
    Q_PROPERTY(QString tier2Summary READ tier2Summary NOTIFY tier2Changed)
    Q_PROPERTY(QString cacheDir READ cacheDir NOTIFY pathsChanged)
    Q_PROPERTY(double thumbDiskUsedMb READ thumbDiskUsedMb NOTIFY thumbStatsChanged)
    Q_PROPERTY(int thumbDiskFileCount READ thumbDiskFileCount NOTIFY thumbStatsChanged)
    Q_PROPERTY(double thumbMemUsedMb READ thumbMemUsedMb NOTIFY thumbStatsChanged)
    Q_PROPERTY(double thumbMemBudgetMb READ thumbMemBudgetMb NOTIFY thumbStatsChanged)
    Q_PROPERTY(int thumbWorkerCount READ thumbWorkerCount NOTIFY thumbStatsChanged)
    Q_PROPERTY(QString thumbCacheSummary READ thumbCacheSummary NOTIFY thumbStatsChanged)
    Q_PROPERTY(bool thumbPregenActive READ thumbPregenActive NOTIFY thumbStatsChanged)
    Q_PROPERTY(bool thumbPregenPaused READ thumbPregenPaused NOTIFY thumbStatsChanged)
    Q_PROPERTY(bool thumbPregenQuotaReached READ thumbPregenQuotaReached NOTIFY thumbStatsChanged)
    Q_PROPERTY(int thumbPregenDone READ thumbPregenDone NOTIFY thumbStatsChanged)
    Q_PROPERTY(int thumbPregenGenerated READ thumbPregenGenerated NOTIFY thumbStatsChanged)
    Q_PROPERTY(int thumbPregenTotal READ thumbPregenTotal NOTIFY thumbStatsChanged)
    Q_PROPERTY(double thumbPregenRatio READ thumbPregenRatio NOTIFY thumbStatsChanged)
    Q_PROPERTY(QString thumbPregenSummary READ thumbPregenSummary NOTIFY thumbStatsChanged)

public:
    // 禁止默认构造，确保 Qt 6 QML_SINGLETON 始终走 `create()` 工厂方法
    explicit MediaLabController(QObject* parent);
    ~MediaLabController() override;

    static void setSingletonInstance(MediaLabController* instance);
    static MediaLabController* create(QQmlEngine* qmlEngine, QJSEngine* jsEngine);

    /// 初始化缓存目录、注册 Rust 缩略图懒升级回调并异步探测 Tier 2 ImageMagick。
    void initialize();

    /// 热更新 Rust 缩略图引擎配置（性能档/质量档、屏幕档位、磁盘配额、跨设备同步目录；零清空）。
    void syncThumbEngineConfig(const QString& thumbMode, int displayTierCode,
                               int recommendedBucket, int diskQuotaMb,
                               const QString& syncThumbsDir = QString());

    /// 启动受本地 SSD 配额（70%）约束的后台低并发 NAS 共享缩略图预热（零阻塞 UI）。
    void startNasThumbPrewarm(const QString& dbPath, const QString& nasSyncDir);

    /// 非阻塞通知取消正在运行的后台 NAS 缩略图预热线程。
    void cancelNasThumbPrewarm();

    /// 记录当前素材库路径与推荐像素桶，供设置页手动「立即补全」触发。
    void setBackgroundPregenTarget(const QString& dbPath, int bucket);

    /// 启动低优先级单线程后台缩略图预生成（受 85% 磁盘配额约束，遇滚动自动暂避）。
    void startBackgroundThumbPregen(const QString& dbPath, int bucket);

    /// 非阻塞取消正在运行的后台缩略图预生成线程。
    void cancelBackgroundThumbPregen();

    /// 通知 Rust 引擎画廊是否处于高速滚动/拖拽滑块期，触发后台预生成让行。
    void setFastScrolling(bool fast);

    /// 应用退出前排空 Rust 缩略图池、NAS 预热与预览解码线程池，防止悬空访问 `MediaRegistry`。
    void shutdown();

    /// 创建供 `QQmlEngine::addImageProvider` 接管的缩略图与预览图提供器。
    [[nodiscard]] ThumbImageProvider* createThumbProvider();
    [[nodiscard]] PreviewImageProvider* createPreviewProvider();

    /// 刷新缩略图本地 SSD 磁盘占用与内存 LRU 统计摘要。
    Q_INVOKABLE void refreshThumbCacheStats();

    /// 设置页手动触发或停止后台全库缩略图预生成。
    Q_INVOKABLE void triggerBackgroundThumbPregenNow();
    Q_INVOKABLE void stopBackgroundThumbPregenNow();

    /// 用户手动清空本地缩略图与预览缓存（内存 LRU + 磁盘 `thumbs/` + `previews/` + SQLite 索引）并刷新画廊。
    Q_INVOKABLE void clearThumbCache();

    /// 立即按指定磁盘配额（MB）执行 LRU 淘汰。
    Q_INVOKABLE void evictThumbCacheNow(int quotaMb);

    /// 主动收缩内存缓存（清空 SDR/HDR 预览 LRU 并将 Rust 缩略图内存 LRU 压至目标 MB，用于闲置/最小化/切库）。
    Q_INVOKABLE void trimMemory(int targetMb = 32);

    /// 显式卸载当前缓存目录对应的 Rust 缩略图引擎实例。
    void releaseThumbEngine();

    [[nodiscard]] bool tier2Available() const noexcept { return m_tier2Available; }
    [[nodiscard]] QString tier2Summary() const { return m_tier2Summary; }
    [[nodiscard]] QString cacheDir() const { return m_cacheDir; }
    [[nodiscard]] double thumbDiskUsedMb() const noexcept { return m_thumbDiskUsedMb; }
    [[nodiscard]] int thumbDiskFileCount() const noexcept { return m_thumbDiskFileCount; }
    [[nodiscard]] double thumbMemUsedMb() const noexcept { return m_thumbMemUsedMb; }
    [[nodiscard]] double thumbMemBudgetMb() const noexcept { return m_thumbMemBudgetMb; }
    [[nodiscard]] int thumbWorkerCount() const noexcept { return m_thumbWorkerCount; }
    [[nodiscard]] QString thumbCacheSummary() const { return m_thumbCacheSummary; }
    [[nodiscard]] bool thumbPregenActive() const noexcept { return m_thumbPregenActive; }
    [[nodiscard]] bool thumbPregenPaused() const noexcept { return m_thumbPregenPaused; }
    [[nodiscard]] bool thumbPregenQuotaReached() const noexcept { return m_thumbPregenQuotaReached; }
    [[nodiscard]] int thumbPregenDone() const noexcept { return m_thumbPregenDone; }
    [[nodiscard]] int thumbPregenGenerated() const noexcept { return m_thumbPregenGenerated; }
    [[nodiscard]] int thumbPregenTotal() const noexcept { return m_thumbPregenTotal; }
    [[nodiscard]] double thumbPregenRatio() const noexcept {
        return m_thumbPregenTotal > 0
                   ? std::clamp(static_cast<double>(m_thumbPregenDone) /
                                    static_cast<double>(m_thumbPregenTotal),
                                0.0, 1.0)
                   : 0.0;
    }
    [[nodiscard]] QString thumbPregenSummary() const { return m_thumbPregenSummary; }
    [[nodiscard]] MediaRegistry* registry() noexcept { return &m_registry; }
    [[nodiscard]] QThreadPool* decodePool() noexcept { return &m_pool; }

signals:
    void tier2Changed();
    void pathsChanged();
    void thumbStatsChanged();
    void thumbCacheCleared();

private:
    static void onRustThumbEventStatic(const char* eventType, const char* payloadJson,
                                       void* userData);
    void applyThumbCacheStatsPayload(const QJsonObject& obj);
    QString resolveCacheDir() const;
    void initTier2Async();

    // 声明顺序重要：`m_pool` 先于 `m_registry` 析构，确保所有解码线程先退出。
    MediaRegistry m_registry;
    QThreadPool m_pool;
    QTimer m_pregenPollTimer;
    SafeEventHandle m_rustEventHandle;
    std::atomic<bool> m_shuttingDown{false};
    bool m_statsRefreshInFlight = false;

    bool m_tier2Available = false;
    QString m_tier2Summary = QStringLiteral("探测中...");
    QString m_cacheDir;
    QString m_lastPregenDbPath;
    int m_lastPregenBucket = 768;
    double m_thumbDiskUsedMb = 0.0;
    int m_thumbDiskFileCount = 0;
    double m_thumbMemUsedMb = 0.0;
    double m_thumbMemBudgetMb = 160.0;
    int m_thumbWorkerCount = 2;
    QString m_thumbCacheSummary = QStringLiteral("统计中...");
    bool m_thumbPregenActive = false;
    bool m_thumbPregenPaused = false;
    bool m_thumbPregenQuotaReached = false;
    int m_thumbPregenDone = 0;
    int m_thumbPregenGenerated = 0;
    int m_thumbPregenTotal = 0;
    QString m_thumbPregenSummary = QStringLiteral("空闲 · 导入素材后自动在后台低占用生成");

    static MediaLabController* s_instance;
};

}  // namespace miaopic
