#include "providers/ColorLutImageProvider.h"

#include "miaopic_ffi.h"

namespace miaopic {

namespace {

void freeLutArc(void* ctx) {
    if (ctx != nullptr) miaopic_ffi_rgba_arc_free(ctx);
}

}  // namespace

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

    if (ffiRes.status.code != MiaoFfiErrorCode_Ok || !ffiRes.rgba_ptr || ffiRes.width == 0 ||
        ffiRes.height == 0 || ffiRes.rgba_arc_ctx == nullptr) {
        miaopic_ffi_image_result_free(ffiRes);
        return {};
    }

    const int w = static_cast<int>(ffiRes.width);
    const int h = static_cast<int>(ffiRes.height);
    void* arcCtx = ffiRes.rgba_arc_ctx;
    const auto* data = static_cast<const uchar*>(ffiRes.rgba_ptr);

    QImage img(data, w, h, static_cast<qsizetype>(w) * 4, QImage::Format_RGBA8888, &freeLutArc,
               arcCtx);
    ffiRes.rgba_ptr = nullptr;
    ffiRes.rgba_len = 0;
    ffiRes.rgba_arc_ctx = nullptr;
    miaopic_ffi_image_result_free(ffiRes);

    if (img.isNull()) {
        freeLutArc(arcCtx);
        return {};
    }
    if (size != nullptr) *size = img.size();
    return img;
}

}  // namespace miaopic
