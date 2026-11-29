#pragma once

#include <QObject>
#include <QQmlEngine>
#include <QString>
#include <QThreadPool>
#include <QVariantList>
#include <QVariantMap>

#include "providers/MediaImageProvider.h"
#include "providers/MediaRegistry.h"

namespace miaopic {

/// Step 0.2 零协议栈出图管线控制器（QML 单例）。
///
/// 负责管理 `MediaRegistry`、后台解码线程池、Tier 2 ImageMagick 初始化以及
/// `v2-qt/test-fixtures/` 验证样本列表；不含图像解码业务逻辑。
class MediaLabController : public QObject {
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

    Q_PROPERTY(QVariantList samples READ samples NOTIFY samplesChanged)
    Q_PROPERTY(int reloadRevision READ reloadRevision NOTIFY reloadRevisionChanged)
    Q_PROPERTY(int stateRevision READ stateRevision NOTIFY stateRevisionChanged)
    Q_PROPERTY(bool tier2Available READ tier2Available NOTIFY tier2Changed)
    Q_PROPERTY(QString tier2Summary READ tier2Summary NOTIFY tier2Changed)
    Q_PROPERTY(QString cacheDir READ cacheDir NOTIFY pathsChanged)
    Q_PROPERTY(QString fixturesDir READ fixturesDir NOTIFY pathsChanged)

public:
    // 禁止默认构造，确保 Qt 6 QML_SINGLETON 始终走 `create()` 工厂方法
    explicit MediaLabController(QObject* parent);
    ~MediaLabController() override;

    static void setSingletonInstance(MediaLabController* instance);
    static MediaLabController* create(QQmlEngine* qmlEngine, QJSEngine* jsEngine);

    /// 初始化缓存目录、Tier 2 探测与验证样本注册。
    void initialize();

    /// 应用退出前排空后台解码线程池，防止悬空访问 `MediaRegistry`。
    void shutdown();

    /// 创建供 `QQmlEngine::addImageProvider` 接管的缩略图与预览图提供器。
    [[nodiscard]] ThumbImageProvider* createThumbProvider();
    [[nodiscard]] PreviewImageProvider* createPreviewProvider();

    /// 清空磁盘缩略图/预览图缓存并触发全部卡片冷解码。
    Q_INVOKABLE void clearCacheAndReload();

    /// 仅刷新修订号（命中磁盘缓存验证）。
    Q_INVOKABLE void reloadAll();

    /// 短时间内连发两次重载，用于验证 `QQuickImageResponse::cancel()` 取消在途解码。
    Q_INVOKABLE void triggerCancelBurst();

    /// 查询指定样本在 thumb / preview 管线下的实时状态与解码指标。
    Q_INVOKABLE QVariantMap stateFor(const QString& key, const QString& kind) const;

    [[nodiscard]] QVariantList samples() const { return m_samples; }
    [[nodiscard]] int reloadRevision() const noexcept { return m_reloadRevision; }
    [[nodiscard]] int stateRevision() const noexcept { return m_stateRevision; }
    [[nodiscard]] bool tier2Available() const noexcept { return m_tier2Available; }
    [[nodiscard]] QString tier2Summary() const { return m_tier2Summary; }
    [[nodiscard]] QString cacheDir() const { return m_cacheDir; }
    [[nodiscard]] QString fixturesDir() const { return m_fixturesDir; }
    [[nodiscard]] MediaRegistry* registry() noexcept { return &m_registry; }
    [[nodiscard]] QThreadPool* decodePool() noexcept { return &m_pool; }

signals:
    void samplesChanged();
    void reloadRevisionChanged();
    void stateRevisionChanged();
    void tier2Changed();
    void pathsChanged();

private:
    QString resolveFixturesDir() const;
    QString resolveCacheDir() const;
    void initTier2();
    void registerFixtureSamples();

    // 声明顺序重要：`m_pool` 先于 `m_registry` 析构，确保所有解码线程先退出。
    MediaRegistry m_registry;
    QThreadPool m_pool;

    QVariantList m_samples;
    int m_reloadRevision = 1;
    int m_stateRevision = 1;
    bool m_tier2Available = false;
    QString m_tier2Summary = QStringLiteral("未初始化");
    QString m_cacheDir;
    QString m_fixturesDir;

    static MediaLabController* s_instance;
};

}  // namespace miaopic
