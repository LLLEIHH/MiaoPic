#pragma once

#include <cstdint>
#include <vector>

extern "C" {
#include <libavutil/pixfmt.h>
}

#include "video/MiaopicVideoAbi.h"

struct AVFormatContext;
struct AVFrame;
struct AVStream;

namespace miaopic::video_internal {

inline constexpr uint8_t kVideoTransferSdr = 0;
inline constexpr uint8_t kVideoTransferPq = 1;
inline constexpr uint8_t kVideoTransferHlg = 2;

inline constexpr uint8_t kVideoPrimariesBt709 = 0;
inline constexpr uint8_t kVideoPrimariesBt2020 = 1;
inline constexpr uint8_t kVideoPrimariesDisplayP3 = 2;

inline constexpr float kSdrRefWhiteNits = 203.0f;
inline constexpr float kPqMaxNits = 10000.0f;

struct Bt2390Params {
    float maxLumPq = 1.0f;
    float maxLumNorm = 1.0f;
    float ks = 1.0f;
};

int detectStreamRotationDeg(const AVStream* st) noexcept;
bool pixFmtHasAlpha(AVPixelFormat fmt) noexcept;
bool pixFmtIsRgb(AVPixelFormat fmt) noexcept;
uint8_t pixFmtBitDepth(AVPixelFormat fmt) noexcept;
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
float computeEffectiveMaxNits(uint8_t isHdr, float maxCllNits, float masteringMaxNits) noexcept;
void extractStreamHdrMetadata(const AVStream* st, const AVFrame* frame,
                              MiaoVideoHdrMetadata* out) noexcept;

uint16_t floatToHalf(float f) noexcept;
float halfToFloat(uint16_t h) noexcept;

float srgbToLinear(float c) noexcept;
float linearToSrgb(float c) noexcept;
float nitsToPq(float nits) noexcept;
float pqToLinearSdrRef(float e) noexcept;
void hlgToLinearSdrRef(float& r, float& g, float& b, uint8_t colorPrimaries) noexcept;
void convertPrimariesToRec709(float& r, float& g, float& b, uint8_t colorPrimaries) noexcept;
void ycbcrToRgbNormalized(float y, float cb, float cr, uint8_t colorMatrix, float& outR,
                          float& outG, float& outB) noexcept;

Bt2390Params makeBt2390Params(float maxNits) noexcept;
void softGamutCompressRec709(float& r, float& g, float& b) noexcept;
void toneMapBt2390ToSdr709(float& r, float& g, float& b, const Bt2390Params& p) noexcept;

void applyHdrToneMapRgba8InPlace(std::vector<uint8_t>& rgba, uint8_t hdrTransfer,
                                 uint8_t colorPrimaries, float maxNits = 1000.0f) noexcept;
void toneMapRgba64ToRgba8(const uint16_t* srcRgba64, uint32_t w, uint32_t h, uint8_t hdrTransfer,
                          uint8_t colorPrimaries, float maxNits,
                          std::vector<uint8_t>& outRgba8);
bool fillProbeInfoFromFormat(AVFormatContext* fmtCtx, int videoIdx, int audioIdx,
                             MiaoVideoProbeInfo* out) noexcept;
void rotateRgba8(const uint8_t* src, uint32_t srcW, uint32_t srcH, int rotDeg,
                 std::vector<uint8_t>& dst, uint32_t& dstW, uint32_t& dstH);

}  // namespace miaopic::video_internal
