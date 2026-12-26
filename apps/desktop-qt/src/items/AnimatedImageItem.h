#pragma once

#include <QImage>
#include <QQuickItem>
#include <QString>
#include <QTimer>
#include <QtQmlIntegration/qqmlintegration.h>

#include <atomic>
#include <cstdint>
#include <memory>
#include <mutex>

struct MiaoAnimHandle;

namespace miaopic {

class ReusableAnimRhiTexture;

/// 基于 Rust 流式双缓冲 C ABI (`miaopic_anim_*`) 的动图渲染组件（GIF / APNG / 动图 WebP）。
///
/// 零依赖 Qt `QMovie` / `qgif.dll` / `qwebp.dll`，后台单线程按需流式解码下一帧并经
/// `ManuallyDrop` 零拷贝移交预乘 `RGBA8888` 像素，严格将内存占用锁定在双缓冲预算内。
class AnimatedImageItem : public QQuickItem {
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(QString sourcePath READ sourcePath WRITE setSourcePath NOTIFY sourceChanged)
    Q_PROPERTY(bool active READ active WRITE setActive NOTIFY activeChanged)
    Q_PROPERTY(bool playing READ playing WRITE setPlaying NOTIFY playbackChanged)
    Q_PROPERTY(int maxEdge READ maxEdge WRITE setMaxEdge NOTIFY sourceChanged)
    Q_PROPERTY(bool grayscale READ grayscale WRITE setGrayscale NOTIFY renderParamsChanged)
    Q_PROPERTY(QString status READ status NOTIFY stateChanged)
    Q_PROPERTY(bool animated READ animated NOTIFY stateChanged)
    Q_PROPERTY(bool hasFrame READ hasFrame NOTIFY stateChanged)
    Q_PROPERTY(int currentFrame READ currentFrame NOTIFY frameChanged)
    Q_PROPERTY(int frameCount READ frameCount NOTIFY stateChanged)

public:
    explicit AnimatedImageItem(QQuickItem* parent = nullptr);
    ~AnimatedImageItem() override;

    QString sourcePath() const { return m_sourcePath; }
    void setSourcePath(const QString& path);

    bool active() const { return m_active; }
    void setActive(bool active);

    bool playing() const { return m_playing; }
    void setPlaying(bool playing);

    int maxEdge() const { return m_maxEdge; }
    void setMaxEdge(int edge);

    bool grayscale() const noexcept { return m_grayscale; }
    void setGrayscale(bool grayscale);

    QString status() const { return m_status; }
    bool animated() const { return m_animated; }
    bool hasFrame() const { return !m_currentImage.isNull(); }
    int currentFrame() const { return m_currentFrame; }
    int frameCount() const { return m_frameCount; }

    Q_INVOKABLE void togglePlay();
    Q_INVOKABLE void stepNext();
    Q_INVOKABLE void prepareForSwitch();

signals:
    void sourceChanged();
    void activeChanged();
    void playbackChanged();
    void renderParamsChanged();
    void stateChanged();
    void frameChanged();

protected:
    void itemChange(ItemChange change, const ItemChangeData& value) override;
    QSGNode* updatePaintNode(QSGNode* oldNode, UpdatePaintNodeData* data) override;
    void releaseResources() override;

private:
    struct SharedStream {
        std::mutex mu;
        MiaoAnimHandle* handle = nullptr;
        ~SharedStream();
    };

    void bindWindowVisibility(QQuickWindow* win);
    [[nodiscard]] bool isWindowActivelyShown() const noexcept;
    void startProbeAndOpen();
    void requestNextFrame(bool immediateDisplay);
    void onFrameTimer();
    void commitDisplayFrame(QImage img, int frameIndex, int frameCount, int delayMs);
    void resetSession();
    void releaseSceneGraphTextureAsync();

    QString m_sourcePath;
    bool m_active = false;
    bool m_playing = true;
    int m_maxEdge = 2560;
    bool m_grayscale = false;
    QString m_status = QStringLiteral("idle");
    bool m_animated = false;
    int m_currentFrame = 0;
    int m_frameCount = 0;

    uint64_t m_sessionSeq = 0;
    std::shared_ptr<std::atomic_bool> m_cancelToken;
    std::shared_ptr<SharedStream> m_stream;

    QImage m_currentImage;
    uint64_t m_textureGen = 0;
    QImage m_prefetchedImage;
    int m_prefetchedFrame = 0;
    int m_prefetchedCount = 0;
    int m_prefetchedDelayMs = 100;
    bool m_decodeInFlight = false;
    QTimer m_frameTimer;
    QMetaObject::Connection m_winVisibleConn;
    QMetaObject::Connection m_winVisibilityConn;
    std::weak_ptr<ReusableAnimRhiTexture> m_liveRhiTex;
};

}  // namespace miaopic
