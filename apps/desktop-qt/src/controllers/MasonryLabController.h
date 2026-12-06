#pragma once

#include <QObject>
#include <QQmlEngine>
#include <QString>
#include <QStringList>

#include <memory>

#include "layout/LayoutIndex.h"
#include "layout/MasonrySourceBase.h"

namespace miaopic {

/// Step 0.3 确定性虚拟瀑布流压测控制器（QML 单例）。
///
/// 负责调用 Rust `miaopic-ffi` 计算 1 万 ~ 10 万卡 20B/项布局、构建 C++ `LayoutIndex`、
/// 采集冷启动耗时与进程常驻内存基线，并向 `MasonryViewportItem` 提供只读布局快照。
class MasonryLabController : public MasonrySourceBase {
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

    Q_PROPERTY(int targetCount READ targetCount NOTIFY layoutUpdated)
    Q_PROPERTY(int totalCount READ totalCount NOTIFY layoutUpdated)
    Q_PROPERTY(int columnCount READ columnCount NOTIFY layoutUpdated)
    Q_PROPERTY(QString viewMode READ viewMode NOTIFY layoutUpdated)
    Q_PROPERTY(double logicalHeight READ logicalHeight NOTIFY layoutUpdated)
    Q_PROPERTY(double columnWidth READ columnWidth NOTIFY layoutUpdated)
    Q_PROPERTY(double footerHeight READ footerHeight CONSTANT)
    Q_PROPERTY(double rustComputeMs READ rustComputeMs NOTIFY layoutUpdated)
    Q_PROPERTY(double indexBuildMs READ indexBuildMs NOTIFY layoutUpdated)
    Q_PROPERTY(int layoutRevision READ layoutRevision NOTIFY layoutUpdated)
    Q_PROPERTY(bool realThumbnails READ realThumbnails WRITE setRealThumbnails NOTIFY realThumbnailsChanged)
    Q_PROPERTY(double processMemoryMb READ processMemoryMb NOTIFY metricsChanged)
    Q_PROPERTY(double coldStartMs READ coldStartMs NOTIFY metricsChanged)
    Q_PROPERTY(QString lastError READ lastError NOTIFY layoutUpdated)

public:
    // 禁止默认构造，确保 Qt 6 QML_SINGLETON 始终走 `create()` 工厂方法
    explicit MasonryLabController(QObject* parent);
    ~MasonryLabController() override = default;

    static void setSingletonInstance(MasonryLabController* instance);
    static MasonryLabController* create(QQmlEngine* qmlEngine, QJSEngine* jsEngine);

    /// 绑定 Step 0.2 已注册的真实缩略图键集合，供 10 万卡压测复用真实出图管线。
    void setFixtureKeys(const QStringList& keys);

    /// 记录应用冷启动耗时（毫秒）。
    void setColdStartMs(double ms);

    /// 按指定容器宽度、规模、列数与排布模式（`masonry` / `grid`）在 Rust 侧计算确定性布局。
    Q_INVOKABLE void recompute(double containerWidth, int count, int columns,
                               const QString& viewMode = QStringLiteral("masonry"));

    /// 刷新当前进程 Working Set 内存读数（MB）。
    Q_INVOKABLE void refreshMemoryUsage();

    void setRealThumbnails(bool enabled);

    [[nodiscard]] int targetCount() const noexcept { return m_targetCount; }
    [[nodiscard]] int totalCount() const noexcept {
        return m_buffer ? static_cast<int>(m_buffer->totalCount()) : 0;
    }
    [[nodiscard]] int columnCount() const noexcept { return m_columnCount; }
    [[nodiscard]] QString viewMode() const { return m_viewMode; }
    [[nodiscard]] double logicalHeight() const noexcept {
        return m_buffer ? m_buffer->logicalHeight() : 0.0;
    }
    [[nodiscard]] double columnWidth() const noexcept {
        return m_buffer ? m_buffer->columnWidth() : 0.0;
    }
    [[nodiscard]] double footerHeight() const noexcept { return m_footerHeight; }
    [[nodiscard]] double rustComputeMs() const noexcept { return m_rustComputeMs; }
    [[nodiscard]] double indexBuildMs() const noexcept { return m_indexBuildMs; }
    [[nodiscard]] int layoutRevision() const noexcept { return m_layoutRevision; }
    [[nodiscard]] bool realThumbnails() const noexcept { return m_realThumbnails; }
    [[nodiscard]] double processMemoryMb() const noexcept { return m_processMemoryMb; }
    [[nodiscard]] double coldStartMs() const noexcept { return m_coldStartMs; }
    [[nodiscard]] QString lastError() const { return m_lastError; }

    [[nodiscard]] std::shared_ptr<const LayoutBuffer> buffer() const override { return m_buffer; }
    [[nodiscard]] std::shared_ptr<const LayoutIndex> index() const override { return m_index; }
    [[nodiscard]] QString thumbnailUrlForIndex(uint32_t itemIndex) const override;

    [[nodiscard]] static double queryProcessWorkingSetMb();

signals:
    void realThumbnailsChanged();
    void metricsChanged();

private:
    std::shared_ptr<LayoutBuffer> m_buffer;
    std::shared_ptr<LayoutIndex> m_index;
    QStringList m_fixtureKeys;

    int m_targetCount = 100'000;
    int m_columnCount = 5;
    QString m_viewMode = QStringLiteral("masonry");
    double m_containerWidth = 1040.0;
    double m_gap = 12.0;
    double m_footerHeight = 44.0;
    uint64_t m_seed = 20260403ULL;

    double m_rustComputeMs = 0.0;
    double m_indexBuildMs = 0.0;
    int m_layoutRevision = 0;
    bool m_realThumbnails = true;
    double m_processMemoryMb = 0.0;
    double m_coldStartMs = 0.0;
    QString m_lastError;

    static MasonryLabController* s_instance;
};

}  // namespace miaopic
