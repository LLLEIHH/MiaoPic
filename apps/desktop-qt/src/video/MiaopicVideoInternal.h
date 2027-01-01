#pragma once

#include <cstdint>
#include <vector>

extern "C" {
#include <libavutil/pixfmt.h>
}

#include "video/MiaopicVideoAbi.h"

struct AVFormatContext;
struct AVStream;

namespace miaopic::video_internal {

inline constexpr uint8_t kVideoTransferSdr = 0;
inline constexpr uint8_t kVideoTransferPq = 1;
inline constexpr uint8_t kVideoTransferHlg = 2;

inline constexpr uint8_t kVideoPrimariesBt709 = 0;
inline constexpr uint8_t kVideoPrimariesBt2020 = 1;
inline constexpr uint8_t kVideoPrimariesDisplayP3 = 2;

int detectStreamRotationDeg(const AVStream* st) noexcept;
bool pixFmtHasAlpha(AVPixelFormat fmt) noexcept;
bool pixFmtIsRgb(AVPixelFormat fmt) noexcept;
AVPixelFormat normalizeDeprecatedYuvj(AVPixelFormat fmt) noexcept;
bool resolveColorFullRange(AVPixelFormat fmt, AVColorRange frameRange,
                           AVColorRange streamRange) noexcept;
uint8_t classifyColorMatrix(AVColorSpace cs, int width, int height) noexcept;
uint8_t resolveColorMatrix(AVColorSpace frameCs, AVColorSpace streamCs, int width,
                           int height) noexcept;
int swsCsFromColorMatrix(uint8_t colorMatrix) noexcept;
uint8_t resolveHdrTransfer(AVColorTransferCharacteristic frameTrc,
                           AVColorTransferCharacteristic streamTrc) noexcept;
uint8_t resolveColorPrimaries(AVColorPrimaries framePri,
                              AVColorPrimaries streamPri) noexcept;
void applyHdrToneMapRgba8InPlace(std::vector<uint8_t>& rgba, uint8_t hdrTransfer,
                                 uint8_t colorPrimaries) noexcept;
bool fillProbeInfoFromFormat(AVFormatContext* fmtCtx, int videoIdx, int audioIdx,
                             MiaoVideoProbeInfo* out) noexcept;
void rotateRgba8(const uint8_t* src, uint32_t srcW, uint32_t srcH, int rotDeg,
                 std::vector<uint8_t>& dst, uint32_t& dstW, uint32_t& dstH);

}  // namespace miaopic::video_internal
