#pragma once

#include <QList>
#include <QObject>
#include <QQmlEngine>
#include <QString>
#include <QStringList>
#include <QThreadPool>
#include <QTimer>
#include <QUrl>

#include <atomic>
#include <cstdint>
#include <memory>
#include <utility>
#include <vector>

#include "controllers/ControllerCommon.h"

namespace miaopic {

class AppShellController;
class LibraryController;
class MediaRegistry;

/// Step 1.5 桌面流转与 Lightbox 预热控制器（QML 单例）：
/// - `Ctrl+C` 复制位图到系统剪贴板（Qt 原生快速解码 + Rust 预览引擎非原生格式兜底，全异步不阻塞主线程）
/// - 原生 `QDrag` 拖出真实原图路径到 Photoshop / Figma / 浏览器 / 资源管理器
/// - 系统默认软件打开与资源管理器定位
/// - Lightbox `N±1` 双向预览缓存异步预热（支持快速翻图取消过期任务）
class TransferController : public QObject {
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

    Q_PROPERTY(bool busyCopy READ busyCopy NOTIFY busyChanged)

public:
    explicit TransferController(QObject* parent);
    ~TransferController() override;

    MIAOPIC_QML_SINGLETON(TransferController);

    void initialize(LibraryController* libraryCtrl, MediaRegistry* registry,
                    QThreadPool* decodePool, AppShellController* shellCtrl);

    /// 异步复制素材位图到系统剪贴板（全格式统一走 Rust 色彩管理预览解码，零 Qt QImageReader 依赖）。
    Q_INVOKABLE void copyBitmapToClipboard(const QString& assetId);

    /// 启动原生 OS 文件拖拽（`QDrag` + `QUrl::fromLocalFile`），供外部软件直接接收真实原图路径。
    Q_INVOKABLE bool startExternalFileDrag(const QStringList& assetIds,
                                           QObject* sourceObject = nullptr);

    /// 使用系统默认软件打开原图。
    Q_INVOKABLE bool openWithDefaultApp(const QString& assetId);

    /// 在系统文件资源管理器中定位并选中原图（Windows: `explorer.exe /select,`）。
    Q_INVOKABLE bool revealInExplorer(const QString& assetId);

    /// 预热 Lightbox `N±1` 邻近素材的高清预览缓存（磁盘 WebP + 内存 `QImage`/HDR LRU，自动取消过期预热）。
    Q_INVOKABLE void preloadPreviewNeighbors(const QStringList& assetIds);

    /// 画廊单选卡片时的轻量预览预热：不取消 Lightbox 关闭回收定时器，若未打开灯箱则 15 秒后自动回收预览缓存。
    Q_INVOKABLE void preloadGallerySelection(const QString& assetId);

    /// 查询指定素材的高清预览是否已驻留内存 LRU 缓存（供 Lightbox 空格/翻页 0ms 秒开直出）。
    Q_INVOKABLE bool hasCachedPreview(const QString& assetId) const;

    /// Lightbox 关闭后延时 5 秒回收内存 SDR/HDR 预览 LRU（若期间重新打开或预热则自动取消）。
    Q_INVOKABLE void scheduleLightboxCacheTrim();

    /// 校验并收集可用于外部拖拽的本地文件 URL 列表（同时供单测直接验证，不阻塞 OS 拖拽循环）。
    [[nodiscard]] QList<QUrl> buildDragUrls(const QStringList& assetIds) const;

    /// 取消全部尚未完成的高清预览预热任务（含退出收尾阶段调用）。
    void cancelPendingPreloads();

    [[nodiscard]] bool busyCopy() const noexcept { return m_busyCopy; }

signals:
    void busyChanged();
    void copyBitmapCompleted(const QString& assetId, bool ok, const QString& message);
    void preloadCompleted(const QString& assetId, bool ok);

private:
    void enqueuePreloads(const QStringList& assetIds, bool keepLightboxCacheAlive);
    bool resolveOnlinePath(const QString& assetId, QString* outPath, QString* outExt,
                           QString* outName, QString* outErr,
                           bool checkDiskExists = true) const;
    void showToast(const QString& msg, const QString& tone = QStringLiteral("info"));

    LibraryController* m_libraryCtrl = nullptr;
    MediaRegistry* m_registry = nullptr;
    QThreadPool* m_pool = nullptr;
    AppShellController* m_shellCtrl = nullptr;

    bool m_busyCopy = false;
    uint64_t m_copySeq = 0;
    QTimer m_lightboxTrimTimer;
    std::shared_ptr<std::atomic<uint64_t>> m_preloadGen;
    std::vector<std::pair<QString, std::shared_ptr<std::atomic_bool>>> m_activePreloadSdr;
    std::vector<std::pair<QString, std::shared_ptr<std::atomic_bool>>> m_activePreloadHdr;
};

}  // namespace miaopic
