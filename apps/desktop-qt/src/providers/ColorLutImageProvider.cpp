#include "providers/ColorLutImageProvider.h"

#include "miaopic_ffi.h"
#include "providers/MediaImageProvider.h"

namespace miaopic {

ColorLutImageProvider::ColorLutImageProvider(IccPathResolver resolver)
    : QQuickImageProvider(QQuickImageProvider::Image), m_resolver(std::move(resolver)) {}

QImage ColorLutImageProvider::requestImage(const QString& id, QSize* size,
                                           const QSize& requestedSize) {
    Q_UNUSED(id);
    Q_UNUSED(requestedSize);
    const QString iccPath = m_resolver ? m_resolver() : QString();
    const QByteArray iccUtf8 = iccPath.toUtf8();
    MiaoFfiImageResult ffiRes = miaopic_color_build_grid_lut_strip(
        iccUtf8.isEmpty() ? nullptr : iccUtf8.constData());

    QImage img;
    if (ffiRes.status.code == MiaoFfiErrorCode_Ok && ffiRes.rgba_arc_ctx != nullptr) {
        img = wrapRustRgba8Image(ffiRes.rgba_ptr, ffiRes.rgba_len, ffiRes.rgba_cap,
                                 ffiRes.rgba_arc_ctx, ffiRes.width, ffiRes.height, false);
    }
    miaopic_ffi_image_result_free(ffiRes);
    if (!img.isNull() && size != nullptr) *size = img.size();
    return img;
}

}  // namespace miaopic
