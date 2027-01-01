#pragma once

#include <cstdint>
#include <vector>

#include "video/MiaopicVideoAbi.h"

struct AVFormatContext;
struct AVStream;
enum AVPixelFormat;
enum AVColorSpace;

namespace miaopic::video_internal {

int detectStreamRotationDeg(const AVStream* st) noexcept;
bool pixFmtHasAlpha(AVPixelFormat fmt) noexcept;
uint8_t classifyColorMatrix(AVColorSpace cs, int width, int height) noexcept;
bool fillProbeInfoFromFormat(AVFormatContext* fmtCtx, int videoIdx, int audioIdx,
                             MiaoVideoProbeInfo* out) noexcept;
void rotateRgba8(const uint8_t* src, uint32_t srcW, uint32_t srcH, int rotDeg,
                 std::vector<uint8_t>& dst, uint32_t& dstW, uint32_t& dstH);

}  // namespace miaopic::video_internal
