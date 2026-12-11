#pragma once

#include <QImage>
#include <QObject>
#include <QQmlEngine>
#include <QString>
#include <QStringList>
#include <QUrl>
#include <QVariantList>
#include <QVariantMap>

#include <cstdint>

#include "controllers/ControllerCommon.h"

namespace miaopic {

class AppShellController;
class EngineController;
class LibraryController;
class MediaRegistry;

/// MiaoPic v3 Studio 工具控制器（QML 单例）：
/// - 全库精确重复（BLAKE3）与视觉相似（pHash）去重工作室
/// - 素材库存储健康与格式/分辨率洞察仪表盘
/// - Lightbox 图像空间图钉批注 CRUD
/// - Rust 并行批量转码 / 缩放 / 模板重命名导出
/// - Lightbox 实时像素吸管（HEX/RGB/HSL）与多格式色板导出
class StudioController : public QObject {
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

    Q_PROPERTY(bool duplicateScanning READ duplicateScanning NOTIFY duplicatesChanged)
    Q_PROPERTY(QString duplicateMode READ duplicateMode NOTIFY duplicatesChanged)
    Q_PROPERTY(int duplicateGroupCount READ duplicateGroupCount NOTIFY duplicatesChanged)
    Q_PROPERTY(int duplicateRedundantCount READ duplicateRedundantCount NOTIFY duplicatesChanged)
    Q_PROPERTY(QString duplicateReclaimableText READ duplicateReclaimableText NOTIFY duplicatesChanged)
    Q_PROPERTY(QVariantList duplicateGroups READ duplicateGroups NOTIFY duplicatesChanged)

    Q_PROPERTY(bool insightsLoading READ insightsLoading NOTIFY insightsChanged)
    Q_PROPERTY(QVariantMap insights READ insights NOTIFY insightsChanged)

    Q_PROPERTY(bool annotationsLoading READ annotationsLoading NOTIFY annotationsChanged)
    Q_PROPERTY(QString annotationsAssetId READ annotationsAssetId NOTIFY annotationsChanged)
    Q_PROPERTY(QVariantList annotations READ annotations NOTIFY annotationsChanged)

    Q_PROPERTY(bool exportRunning READ exportRunning NOTIFY exportStateChanged)
    Q_PROPERTY(QString lastExportSummary READ lastExportSummary NOTIFY exportStateChanged)

public:
    explicit StudioController(QObject* parent);
    ~StudioController() override = default;

    MIAOPIC_QML_SINGLETON(StudioController);

    void initialize(EngineController* engineCtrl, LibraryController* libraryCtrl,
                    MediaRegistry* mediaRegistry, AppShellController* shellCtrl);

    // 1. 全库去重与相似聚类
    Q_INVOKABLE void scanDuplicates(const QString& mode = QStringLiteral("exact"),
                                    int maxDistance = 8);
    Q_INVOKABLE QStringList recommendedRedundantIds() const;
    Q_INVOKABLE void clearDuplicates();

    // 2. 素材库洞察仪表盘
    Q_INVOKABLE void loadInsights();

    // 3. 图像空间图钉批注
    Q_INVOKABLE void loadAnnotations(const QString& assetId);
    Q_INVOKABLE void clearAnnotations();
    Q_INVOKABLE void addAnnotation(const QString& assetId, double xNorm, double yNorm,
                                   const QString& content,
                                   const QString& color = QStringLiteral("#FF5A1F"));
    Q_INVOKABLE void deleteAnnotation(const QString& id);

    // 4. 批量转码 / 缩放 / 模板重命名导出
    Q_INVOKABLE void runBatchExport(const QStringList& assetIds, const QString& destDirOrUrl,
                                    const QString& format, int quality, int maxEdge,
                                    const QString& renamePattern);

    // 5. Lightbox 实时像素吸管（后台解码 + RGBA8888 内存缓存，绝不在 GUI 线程同步解 PSD/RAW/HDR）
    Q_INVOKABLE void prepareSampleImage(const QString& absPath,
                                        const QString& assetId = QString());
    Q_INVOKABLE QVariantMap samplePixel(const QString& absPath, double normX, double normY);
    Q_INVOKABLE void clearSampleCache();

    // 6. 一键多格式色板导出（css / json / tailwind / hex）
    Q_INVOKABLE void copyPaletteAs(const QVariantList& palettes, const QString& format);

    // 7. 通用字节格式化辅助
    Q_INVOKABLE QString formatBytes(qint64 bytes) const { return AppPaths::formatBytes(bytes); }
    Q_INVOKABLE QString urlToLocalPath(const QUrl& url) const { return AppPaths::urlToNativePath(url); }

    [[nodiscard]] bool duplicateScanning() const noexcept { return m_duplicateScanning; }
    [[nodiscard]] QString duplicateMode() const { return m_duplicateMode; }
    [[nodiscard]] int duplicateGroupCount() const noexcept { return m_duplicateGroupCount; }
    [[nodiscard]] int duplicateRedundantCount() const noexcept { return m_duplicateRedundantCount; }
    [[nodiscard]] QString duplicateReclaimableText() const { return m_duplicateReclaimableText; }
    [[nodiscard]] QVariantList duplicateGroups() const { return m_duplicateGroups; }

    [[nodiscard]] bool insightsLoading() const noexcept { return m_insightsLoading; }
    [[nodiscard]] QVariantMap insights() const { return m_insights; }

    [[nodiscard]] bool annotationsLoading() const noexcept { return m_annotationsLoading; }
    [[nodiscard]] QString annotationsAssetId() const { return m_annotationsAssetId; }
    [[nodiscard]] QVariantList annotations() const { return m_annotations; }

    [[nodiscard]] bool exportRunning() const noexcept { return m_exportRunning; }
    [[nodiscard]] QString lastExportSummary() const { return m_lastExportSummary; }

signals:
    void duplicatesChanged();
    void insightsChanged();
    void annotationsChanged();
    void exportStateChanged();
    void batchExportFinished(bool ok, const QString& summary);
    void sampleImageReady(const QString& absPath);

private:
    [[nodiscard]] bool isLibraryReady() const;
    template <typename FfiFn, typename ReplyFn, typename... Args>
    void dispatchStudioLoad(bool StudioController::* loadingFlag, uint64_t StudioController::* seqField,
                            void (StudioController::* notifySig)(), FfiFn ffiFn, ReplyFn&& onReply,
                            Args&&... args);
    QString resolveCacheRoot() const;
    void showToast(const QString& text, const QString& tone = QStringLiteral("info"));

    EngineController* m_engineCtrl = nullptr;
    LibraryController* m_libraryCtrl = nullptr;
    MediaRegistry* m_mediaRegistry = nullptr;
    AppShellController* m_shellCtrl = nullptr;

    bool m_duplicateScanning = false;
    QString m_duplicateMode = QStringLiteral("exact");
    int m_duplicateGroupCount = 0;
    int m_duplicateRedundantCount = 0;
    QString m_duplicateReclaimableText = QStringLiteral("0 B");
    QVariantList m_duplicateGroups;
    uint64_t m_dupSeq = 0;

    bool m_insightsLoading = false;
    QVariantMap m_insights;
    uint64_t m_insightsSeq = 0;

    bool m_annotationsLoading = false;
    QString m_annotationsAssetId;
    QVariantList m_annotations;
    uint64_t m_annotSeq = 0;

    bool m_exportRunning = false;
    QString m_lastExportSummary;

    QString m_cachedSamplePath;
    QString m_sampleLoadingPath;
    QImage m_cachedSampleImage;
    bool m_sampleHasCmyk = false;
    uint64_t m_sampleSeq = 0;
};

}  // namespace miaopic
