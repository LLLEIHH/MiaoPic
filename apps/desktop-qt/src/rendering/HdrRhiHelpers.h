#pragma once

#include <QByteArray>
#include <QPoint>
#include <QSize>
#include <rhi/qrhi.h>

#include <vector>

namespace miaopic {

/// 上传连续内存的 2D 纹理子资源（支持 RGBA8 / RGBA16F 等任意定长像素格式）。
inline void uploadTexture2D(QRhiResourceUpdateBatch* updates, QRhiTexture* tex,
                            const QByteArray& rawBytes, QSize size, quint32 bytesPerPixel) {
    QRhiTextureSubresourceUploadDescription desc(rawBytes);
    desc.setSourceSize(size);
    desc.setDestinationTopLeft(QPoint(0, 0));
    desc.setDataStride(static_cast<quint32>(size.width()) * bytesPerPixel);
    updates->uploadTexture(tex, QRhiTextureUploadEntry(0, 0, desc));
}

/// 将 `gridSize³` RGBA16F 3D LUT 逐深度切片上传至 `QRhiTexture::ThreeDimensional`。
inline void uploadLut3DRgba16f(QRhiResourceUpdateBatch* updates, QRhiTexture* tex, const char* data,
                               int gridSize) {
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
}

}  // namespace miaopic
