#pragma once

#include <QImage>
#include <QQuickImageProvider>
#include <QString>

#include <functional>

namespace miaopic {

/// 同步零拷贝 3D LUT 2D Strip (`1089×33` RGBA8) 图像提供器（`image://miaopic-lut/...`）。
///
/// 全画廊所有缩略图卡片共享这一张 140 KB GPU 纹理，供 `rounded_clip.frag` 对广色域 SDR 屏幕
/// 实时执行 `sRGB → Screen ICC` 防过饱和校准；当屏幕为标准 sRGB 或由 OS ACM/HDR 托管时返回恒等 LUT。
class ColorLutImageProvider final : public QQuickImageProvider {
public:
    using IccPathResolver = std::function<QString()>;

    explicit ColorLutImageProvider(IccPathResolver resolver);

    QImage requestImage(const QString& id, QSize* size, const QSize& requestedSize) override;

private:
    IccPathResolver m_resolver;
};

}  // namespace miaopic
