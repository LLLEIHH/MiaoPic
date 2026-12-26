#pragma once

#include <QByteArray>
#include <QPoint>
#include <QSize>
#include <rhi/qrhi.h>

#include <cstdint>
#include <limits>
#include <vector>

namespace miaopic {

/// 无溢出校验 2D 纹理上传缓冲区的实际字节数是否满足 `width * height * bytesPerPixel`。
[[nodiscard]] inline bool hasValidTexture2DBytes(qsizetype actualBytes, QSize size,
                                                 quint32 bytesPerPixel) noexcept {
    if (actualBytes <= 0 || size.width() <= 0 || size.height() <= 0 || bytesPerPixel == 0) {
        return false;
    }
    const uint64_t w = static_cast<uint64_t>(size.width());
    const uint64_t h = static_cast<uint64_t>(size.height());
    const uint64_t bpp = static_cast<uint64_t>(bytesPerPixel);
    if (w > static_cast<uint64_t>(std::numeric_limits<uint32_t>::max()) / bpp) {
        return false;
    }
    const uint64_t rowBytes = w * bpp;
    if (rowBytes > std::numeric_limits<uint64_t>::max() / h) {
        return false;
    }
    const uint64_t expectedBytes = rowBytes * h;
    return static_cast<uint64_t>(actualBytes) >= expectedBytes;
}

/// 无溢出校验 3D RGBA16F LUT 缓冲区的实际字节数是否满足 `gridSize³ * 8`。
[[nodiscard]] inline bool hasValidLut3DRgba16fBytes(qsizetype actualBytes, int gridSize) noexcept {
    if (actualBytes <= 0 || gridSize <= 0 || gridSize > 512) {
        return false;
    }
    const uint64_t g = static_cast<uint64_t>(gridSize);
    const uint64_t expectedBytes = g * g * g * 8ULL;
    return static_cast<uint64_t>(actualBytes) >= expectedBytes;
}

/// 上传连续内存的 2D 纹理子资源（支持 RGBA8 / RGBA16F 等任意定长像素格式）。
inline bool uploadTexture2D(QRhiResourceUpdateBatch* updates, QRhiTexture* tex,
                            const QByteArray& rawBytes, QSize size, quint32 bytesPerPixel) {
    if (updates == nullptr || tex == nullptr ||
        !hasValidTexture2DBytes(rawBytes.size(), size, bytesPerPixel)) {
        return false;
    }
    QRhiTextureSubresourceUploadDescription desc(rawBytes);
    desc.setSourceSize(size);
    desc.setDestinationTopLeft(QPoint(0, 0));
    desc.setDataStride(static_cast<quint32>(size.width()) * bytesPerPixel);
    updates->uploadTexture(tex, QRhiTextureUploadEntry(0, 0, desc));
    return true;
}

/// 将 `gridSize³` RGBA16F 3D LUT 逐深度切片上传至 `QRhiTexture::ThreeDimensional`（强制核验字节长度防堆越界）。
inline bool uploadLut3DRgba16f(QRhiResourceUpdateBatch* updates, QRhiTexture* tex, const char* data,
                               qsizetype dataByteLen, int gridSize) {
    if (updates == nullptr || tex == nullptr || data == nullptr ||
        !hasValidLut3DRgba16fBytes(dataByteLen, gridSize)) {
        return false;
    }
    const qsizetype sliceBytes = static_cast<qsizetype>(gridSize) * gridSize * 8;
    std::vector<QRhiTextureUploadEntry> entries;
    entries.reserve(static_cast<size_t>(gridSize));
    for (int z = 0; z < gridSize; ++z) {
        const QByteArray sliceView = QByteArray::fromRawData(data + z * sliceBytes, sliceBytes);
        QRhiTextureSubresourceUploadDescription desc(sliceView);
        desc.setSourceSize(QSize(gridSize, gridSize));
        desc.setDestinationTopLeft(QPoint(0, 0));
        desc.setDataStride(static_cast<quint32>(gridSize) * 8u);
        entries.emplace_back(z, 0, desc);
    }
    QRhiTextureUploadDescription uploadDesc;
    uploadDesc.setEntries(entries.cbegin(), entries.cend());
    updates->uploadTexture(tex, uploadDesc);
    return true;
}

}  // namespace miaopic
