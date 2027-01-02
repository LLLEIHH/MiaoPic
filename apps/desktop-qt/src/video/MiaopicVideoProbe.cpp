#include "video/MiaopicVideoAbi.h"
#include "video/MiaopicVideoInternal.h"

#include <algorithm>
#include <cmath>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <string>
#include <vector>

#if defined(_MSC_VER)
#pragma warning(push)
#pragma warning(disable : 4244 4267 4996)
#endif
extern "C" {
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/avutil.h>
#include <libavutil/display.h>
#include <libavutil/frame.h>
#include <libavutil/imgutils.h>
#include <libavutil/mastering_display_metadata.h>
#include <libavutil/pixdesc.h>
#include <libswscale/swscale.h>
}
#if defined(_MSC_VER)
#pragma warning(pop)
#endif

namespace miaopic::video_internal {

namespace {

void copyTrunc(char* dst, size_t cap, const char* src) noexcept {
    if (dst == nullptr || cap == 0) return;
    if (src == nullptr) {
        dst[0] = '\0';
        return;
    }
    const size_t n = std::min(std::strlen(src), cap - 1);
    std::memcpy(dst, src, n);
    dst[n] = '\0';
}

int normalizeRotationDeg(double rawDeg) noexcept {
    // av_display_rotation_get 返回需要逆时针补偿的角度；转换为顺时针展示旋转角（0/90/180/270）
    double cw = std::fmod(-rawDeg, 360.0);
    if (cw < 0.0) cw += 360.0;
    const int snapped = (static_cast<int>(std::llround(cw / 90.0)) * 90) % 360;
    return snapped < 0 ? snapped + 360 : snapped;
}

}  // namespace

int detectStreamRotationDeg(const AVStream* st) noexcept {
    if (st == nullptr) return 0;
    if (st->codecpar != nullptr && st->codecpar->coded_side_data != nullptr &&
        st->codecpar->nb_coded_side_data > 0) {
        const AVPacketSideData* sd = av_packet_side_data_get(
            st->codecpar->coded_side_data, st->codecpar->nb_coded_side_data,
            AV_PKT_DATA_DISPLAYMATRIX);
        if (sd != nullptr && sd->size >= static_cast<size_t>(9 * sizeof(int32_t))) {
            const double deg =
                av_display_rotation_get(reinterpret_cast<const int32_t*>(sd->data));
            if (std::isfinite(deg)) {
                return normalizeRotationDeg(deg);
            }
        }
    }
    if (st->metadata != nullptr) {
        const AVDictionaryEntry* tag = av_dict_get(st->metadata, "rotate", nullptr, 0);
        if (tag != nullptr && tag->value != nullptr) {
            const int deg = std::atoi(tag->value);
            const int snapped = (((deg % 360) + 360) % 360);
            if (snapped == 90 || snapped == 180 || snapped == 270) return snapped;
        }
    }
    return 0;
}

bool pixFmtHasAlpha(AVPixelFormat fmt) noexcept {
    const AVPixFmtDescriptor* desc = av_pix_fmt_desc_get(fmt);
    return desc != nullptr && (desc->flags & AV_PIX_FMT_FLAG_ALPHA) != 0;
}

bool pixFmtIsRgb(AVPixelFormat fmt) noexcept {
    const AVPixFmtDescriptor* desc = av_pix_fmt_desc_get(fmt);
    return desc != nullptr && (desc->flags & AV_PIX_FMT_FLAG_RGB) != 0;
}

uint8_t pixFmtBitDepth(AVPixelFormat fmt) noexcept {
    const AVPixFmtDescriptor* desc = av_pix_fmt_desc_get(fmt);
    if (desc == nullptr || desc->nb_components <= 0 || desc->comp[0].depth <= 0) {
        return 8u;
    }
    return static_cast<uint8_t>(std::clamp(desc->comp[0].depth, 8, 16));
}

AVPixelFormat normalizeDeprecatedYuvj(AVPixelFormat fmt) noexcept {
    switch (fmt) {
        case AV_PIX_FMT_YUVJ420P: return AV_PIX_FMT_YUV420P;
        case AV_PIX_FMT_YUVJ422P: return AV_PIX_FMT_YUV422P;
        case AV_PIX_FMT_YUVJ444P: return AV_PIX_FMT_YUV444P;
        case AV_PIX_FMT_YUVJ440P: return AV_PIX_FMT_YUV440P;
        case AV_PIX_FMT_YUVJ411P: return AV_PIX_FMT_YUV411P;
        default: return fmt;
    }
}

bool resolveColorFullRange(AVPixelFormat fmt, AVColorRange frameRange,
                           AVColorRange streamRange) noexcept {
    if (frameRange == AVCOL_RANGE_JPEG) return true;
    if (frameRange == AVCOL_RANGE_MPEG) return false;
    if (normalizeDeprecatedYuvj(fmt) != fmt) return true;
    return streamRange == AVCOL_RANGE_JPEG;
}

uint8_t classifyColorMatrix(AVColorSpace cs, int width, int height) noexcept {
    switch (cs) {
        case AVCOL_SPC_BT470BG:
        case AVCOL_SPC_SMPTE170M:
        case AVCOL_SPC_SMPTE240M:
            return MIAOPIC_VIDEO_MATRIX_BT601;
        case AVCOL_SPC_BT2020_NCL:
        case AVCOL_SPC_BT2020_CL:
            return MIAOPIC_VIDEO_MATRIX_BT2020;
        case AVCOL_SPC_BT709:
            return MIAOPIC_VIDEO_MATRIX_BT709;
        default:
            return (width < 1280 && height < 720) ? MIAOPIC_VIDEO_MATRIX_BT601
                                                  : MIAOPIC_VIDEO_MATRIX_BT709;
    }
}

uint8_t resolveColorMatrix(AVColorSpace frameCs, AVColorSpace streamCs, int width,
                           int height) noexcept {
    if (frameCs != AVCOL_SPC_UNSPECIFIED && frameCs != AVCOL_SPC_RESERVED) {
        return classifyColorMatrix(frameCs, width, height);
    }
    if (streamCs != AVCOL_SPC_UNSPECIFIED && streamCs != AVCOL_SPC_RESERVED) {
        return classifyColorMatrix(streamCs, width, height);
    }
    return classifyColorMatrix(AVCOL_SPC_UNSPECIFIED, width, height);
}

int swsCsFromColorMatrix(uint8_t colorMatrix) noexcept {
    if (colorMatrix == MIAOPIC_VIDEO_MATRIX_BT601) return SWS_CS_ITU601;
    if (colorMatrix == MIAOPIC_VIDEO_MATRIX_BT2020) return SWS_CS_BT2020;
    return SWS_CS_ITU709;
}

uint8_t resolveHdrTransfer(AVColorTransferCharacteristic frameTrc,
                           AVColorTransferCharacteristic streamTrc) noexcept {
    const AVColorTransferCharacteristic trc =
        (frameTrc != AVCOL_TRC_UNSPECIFIED && frameTrc != AVCOL_TRC_RESERVED) ? frameTrc
                                                                              : streamTrc;
    if (trc == AVCOL_TRC_SMPTE2084) return kVideoTransferPq;
    if (trc == AVCOL_TRC_ARIB_STD_B67) return kVideoTransferHlg;
    return kVideoTransferSdr;
}

uint8_t resolveColorPrimaries(AVColorPrimaries framePri,
                              AVColorPrimaries streamPri) noexcept {
    const AVColorPrimaries pri =
        (framePri != AVCOL_PRI_UNSPECIFIED && framePri != AVCOL_PRI_RESERVED) ? framePri
                                                                              : streamPri;
    if (pri == AVCOL_PRI_BT2020) return kVideoPrimariesBt2020;
    if (pri == AVCOL_PRI_SMPTE432 || pri == AVCOL_PRI_SMPTE431) return kVideoPrimariesDisplayP3;
    return kVideoPrimariesBt709;
}

float computeEffectiveMaxNits(uint8_t isHdr, float maxCllNits, float masteringMaxNits) noexcept {
    if (isHdr == 0u) {
        return kSdrRefWhiteNits;
    }
    if (std::isfinite(maxCllNits) && maxCllNits >= 250.0f && maxCllNits <= 10000.0f) {
        return maxCllNits;
    }
    if (std::isfinite(masteringMaxNits) && masteringMaxNits >= 250.0f &&
        masteringMaxNits <= 10000.0f) {
        return masteringMaxNits;
    }
    return 1000.0f;
}

void extractStreamHdrMetadata(const AVStream* st, const AVFrame* frame,
                              MiaoVideoHdrMetadata* out) noexcept {
    if (out == nullptr) return;
    MiaoVideoHdrMetadata meta{};

    const AVCodecParameters* vpar = (st != nullptr) ? st->codecpar : nullptr;
    const AVColorTransferCharacteristic frameTrc =
        (frame != nullptr) ? frame->color_trc : AVCOL_TRC_UNSPECIFIED;
    const AVColorTransferCharacteristic streamTrc =
        (vpar != nullptr) ? vpar->color_trc : AVCOL_TRC_UNSPECIFIED;
    const AVColorPrimaries framePri =
        (frame != nullptr) ? frame->color_primaries : AVCOL_PRI_UNSPECIFIED;
    const AVColorPrimaries streamPri =
        (vpar != nullptr) ? vpar->color_primaries : AVCOL_PRI_UNSPECIFIED;

    meta.hdr_transfer = resolveHdrTransfer(frameTrc, streamTrc);
    meta.color_primaries = resolveColorPrimaries(framePri, streamPri);
    meta.is_hdr = (meta.hdr_transfer != kVideoTransferSdr) ? 1u : 0u;

    uint8_t bitDepth = 8u;
    bool gotBitDepth = false;
    if (frame != nullptr && frame->format != AV_PIX_FMT_NONE) {
        const auto fFmt = static_cast<AVPixelFormat>(frame->format);
        const AVPixFmtDescriptor* desc = av_pix_fmt_desc_get(fFmt);
        if (desc != nullptr && (desc->flags & AV_PIX_FMT_FLAG_HWACCEL) == 0 &&
            desc->nb_components > 0 && desc->comp[0].depth > 0) {
            bitDepth = pixFmtBitDepth(fFmt);
            gotBitDepth = true;
        }
    }
    if (!gotBitDepth && vpar != nullptr) {
        if (vpar->format != AV_PIX_FMT_NONE) {
            bitDepth = pixFmtBitDepth(static_cast<AVPixelFormat>(vpar->format));
            gotBitDepth = true;
        } else if (vpar->bits_per_raw_sample >= 8 && vpar->bits_per_raw_sample <= 16) {
            bitDepth = static_cast<uint8_t>(vpar->bits_per_raw_sample);
            gotBitDepth = true;
        }
    }
    meta.bit_depth = bitDepth;

    auto applyCll = [&](const uint8_t* data, size_t size) noexcept {
        if (data == nullptr || size < sizeof(AVContentLightMetadata)) return;
        const auto* cll = reinterpret_cast<const AVContentLightMetadata*>(data);
        if (cll->MaxCLL > 0u) {
            meta.max_cll_nits = static_cast<float>(cll->MaxCLL);
        }
        if (cll->MaxFALL > 0u) {
            meta.max_fall_nits = static_cast<float>(cll->MaxFALL);
        }
    };
    auto applyMdm = [&](const uint8_t* data, size_t size) noexcept {
        if (data == nullptr || size < sizeof(AVMasteringDisplayMetadata)) return;
        const auto* mdm = reinterpret_cast<const AVMasteringDisplayMetadata*>(data);
        if (mdm->has_luminance != 0) {
            if (mdm->max_luminance.den > 0) {
                const double maxL = av_q2d(mdm->max_luminance);
                if (std::isfinite(maxL) && maxL > 0.0) {
                    meta.mastering_max_nits = static_cast<float>(maxL);
                }
            }
            if (mdm->min_luminance.den > 0) {
                const double minL = av_q2d(mdm->min_luminance);
                if (std::isfinite(minL) && minL >= 0.0) {
                    meta.mastering_min_nits = static_cast<float>(minL);
                }
            }
        }
    };

    if (vpar != nullptr && vpar->coded_side_data != nullptr && vpar->nb_coded_side_data > 0) {
        const AVPacketSideData* cllSd = av_packet_side_data_get(
            vpar->coded_side_data, vpar->nb_coded_side_data, AV_PKT_DATA_CONTENT_LIGHT_LEVEL);
        if (cllSd != nullptr) {
            applyCll(cllSd->data, cllSd->size);
        }
        const AVPacketSideData* mdmSd =
            av_packet_side_data_get(vpar->coded_side_data, vpar->nb_coded_side_data,
                                    AV_PKT_DATA_MASTERING_DISPLAY_METADATA);
        if (mdmSd != nullptr) {
            applyMdm(mdmSd->data, mdmSd->size);
        }
    }

    if (frame != nullptr) {
        const AVFrameSideData* fCllSd =
            av_frame_get_side_data(frame, AV_FRAME_DATA_CONTENT_LIGHT_LEVEL);
        if (fCllSd != nullptr) {
            applyCll(fCllSd->data, fCllSd->size);
        }
        const AVFrameSideData* fMdmSd =
            av_frame_get_side_data(frame, AV_FRAME_DATA_MASTERING_DISPLAY_METADATA);
        if (fMdmSd != nullptr) {
            applyMdm(fMdmSd->data, fMdmSd->size);
        }
    }

    meta.effective_max_nits =
        computeEffectiveMaxNits(meta.is_hdr, meta.max_cll_nits, meta.mastering_max_nits);
    *out = meta;
}

uint16_t floatToHalf(float f) noexcept {
    if (!std::isfinite(f)) {
        if (std::isnan(f)) return 0u;
        f = (f > 0.0f) ? 65000.0f : -65000.0f;
    } else {
        f = std::clamp(f, -65000.0f, 65000.0f);
    }

    uint32_t bits = 0u;
    std::memcpy(&bits, &f, sizeof(bits));
    const uint32_t sign = (bits >> 16) & 0x8000u;
    const uint32_t exp = (bits >> 23) & 0xFFu;
    const uint32_t mant = bits & 0x007FFFFFu;

    if (exp == 0u) {
        return static_cast<uint16_t>(sign);
    }

    const int32_t halfExp = static_cast<int32_t>(exp) - 127 + 15;
    if (halfExp >= 31) {
        return static_cast<uint16_t>(sign | 0x7BFFu);
    }
    if (halfExp <= 0) {
        if (halfExp < -10) {
            return static_cast<uint16_t>(sign);
        }
        const uint32_t fullMant = mant | 0x00800000u;
        const uint32_t shift = static_cast<uint32_t>(14 - halfExp);
        const uint32_t halfMant = fullMant >> shift;
        const uint32_t remainder = fullMant & ((1u << shift) - 1u);
        const uint32_t halfway = 1u << (shift - 1u);
        const uint32_t roundUp =
            (remainder > halfway || (remainder == halfway && (halfMant & 1u) != 0u)) ? 1u : 0u;
        return static_cast<uint16_t>(sign | (halfMant + roundUp));
    }

    uint32_t halfMant = mant >> 13;
    const uint32_t remainder = mant & 0x1FFFu;
    if (remainder > 0x1000u || (remainder == 0x1000u && (halfMant & 1u) != 0u)) {
        ++halfMant;
        if (halfMant == 0x0400u) {
            halfMant = 0u;
            const uint32_t incExp = static_cast<uint32_t>(halfExp + 1);
            if (incExp >= 31u) {
                return static_cast<uint16_t>(sign | 0x7BFFu);
            }
            return static_cast<uint16_t>(sign | (incExp << 10));
        }
    }
    return static_cast<uint16_t>(sign | (static_cast<uint32_t>(halfExp) << 10) | halfMant);
}

float halfToFloat(uint16_t h) noexcept {
    const uint32_t sign = static_cast<uint32_t>(h & 0x8000u) << 16;
    const uint32_t exp = (h >> 10) & 0x1Fu;
    const uint32_t mant = h & 0x03FFu;
    uint32_t bits = 0u;
    if (exp == 0u) {
        if (mant == 0u) {
            bits = sign;
        } else {
            uint32_t m = mant;
            int32_t e = -14;
            while ((m & 0x0400u) == 0u) {
                m <<= 1;
                --e;
            }
            m &= 0x03FFu;
            bits = sign | (static_cast<uint32_t>(e + 127) << 23) | (m << 13);
        }
    } else if (exp == 31u) {
        bits = sign | 0x7F800000u | (mant << 13);
    } else {
        bits = sign | ((exp + 112u) << 23) | (mant << 13);
    }
    float out = 0.0f;
    std::memcpy(&out, &bits, sizeof(out));
    return out;
}

float srgbToLinear(float c) noexcept {
    const float x = std::clamp(c, 0.0f, 1.0f);
    return (x <= 0.04045f) ? (x / 12.92f) : std::pow((x + 0.055f) / 1.055f, 2.4f);
}

float linearToSrgb(float c) noexcept {
    const float x = std::clamp(c, 0.0f, 1.0f);
    return (x <= 0.0031308f) ? (x * 12.92f)
                             : (1.055f * std::pow(x, 1.0f / 2.4f) - 0.055f);
}

float nitsToPq(float nits) noexcept {
    constexpr float m1 = 2610.0f / 16384.0f;
    constexpr float m2 = (2523.0f / 4096.0f) * 128.0f;
    constexpr float c1 = 3424.0f / 4096.0f;
    constexpr float c2 = (2413.0f / 4096.0f) * 32.0f;
    constexpr float c3 = (2392.0f / 4096.0f) * 32.0f;
    const float ym = std::pow(std::clamp(nits / kPqMaxNits, 0.0f, 1.0f), m1);
    return std::pow((c1 + c2 * ym) / (1.0f + c3 * ym), m2);
}

float pqToLinearSdrRef(float e) noexcept {
    constexpr float m1 = 2610.0f / 16384.0f;
    constexpr float m2 = (2523.0f / 4096.0f) * 128.0f;
    constexpr float c1 = 3424.0f / 4096.0f;
    constexpr float c2 = (2413.0f / 4096.0f) * 32.0f;
    constexpr float c3 = (2392.0f / 4096.0f) * 32.0f;
    const float p = std::pow(std::clamp(e, 0.0f, 1.0f), 1.0f / m2);
    const float num = std::max(p - c1, 0.0f);
    const float den = std::max(c2 - c3 * p, 1e-7f);
    return std::pow(num / den, 1.0f / m1) * (kPqMaxNits / kSdrRefWhiteNits);
}

void hlgToLinearSdrRef(float& r, float& g, float& b, uint8_t colorPrimaries) noexcept {
    auto invOetf = [](float e) noexcept -> float {
        constexpr float a = 0.17883277f;
        constexpr float kB = 0.28466892f;
        constexpr float c = 0.55991073f;
        const float x = std::clamp(e, 0.0f, 1.0f);
        return (x <= 0.5f) ? ((x * x) / 3.0f) : ((std::exp((x - c) / a) + kB) / 12.0f);
    };
    const float er = invOetf(r);
    const float eg = invOetf(g);
    const float eb = invOetf(b);
    const float ys = (colorPrimaries == kVideoPrimariesBt2020)
                         ? (0.2627f * er + 0.6780f * eg + 0.0593f * eb)
                         : (0.2126f * er + 0.7152f * eg + 0.0722f * eb);
    const float gain = std::pow(std::max(ys, 1e-6f), 0.2f) * (1000.0f / kSdrRefWhiteNits);
    r = er * gain;
    g = eg * gain;
    b = eb * gain;
}

void convertPrimariesToRec709(float& r, float& g, float& b, uint8_t colorPrimaries) noexcept {
    if (colorPrimaries == kVideoPrimariesBt2020) {
        const float r709 = 1.660491f * r - 0.587641f * g - 0.072850f * b;
        const float g709 = -0.124550f * r + 1.132900f * g - 0.008349f * b;
        const float b709 = -0.018151f * r - 0.100579f * g + 1.118730f * b;
        r = r709;
        g = g709;
        b = b709;
    } else if (colorPrimaries == kVideoPrimariesDisplayP3) {
        const float r709 = 1.224940f * r - 0.224940f * g;
        const float g709 = -0.042057f * r + 1.042057f * g;
        const float b709 = -0.019638f * r - 0.078636f * g + 1.098274f * b;
        r = r709;
        g = g709;
        b = b709;
    }
}

void ycbcrToRgbNormalized(float y, float cb, float cr, uint8_t colorMatrix, float& outR,
                          float& outG, float& outB) noexcept {
    float r = 0.0f;
    float g = 0.0f;
    float b = 0.0f;
    if (colorMatrix == MIAOPIC_VIDEO_MATRIX_BT2020) {
        r = y + 1.4746f * cr;
        g = y - 0.164553f * cb - 0.571353f * cr;
        b = y + 1.8814f * cb;
    } else if (colorMatrix == MIAOPIC_VIDEO_MATRIX_BT601) {
        r = y + 1.4020f * cr;
        g = y - 0.344136f * cb - 0.714136f * cr;
        b = y + 1.7720f * cb;
    } else {
        r = y + 1.5748f * cr;
        g = y - 0.187324f * cb - 0.468124f * cr;
        b = y + 1.8556f * cb;
    }
    outR = std::clamp(r, 0.0f, 1.0f);
    outG = std::clamp(g, 0.0f, 1.0f);
    outB = std::clamp(b, 0.0f, 1.0f);
}

Bt2390Params makeBt2390Params(float maxNits) noexcept {
    constexpr float targetNits = kSdrRefWhiteNits;
    constexpr float minPeak = targetNits + 1.0f;
    const float srcPeak = std::isfinite(maxNits)
                              ? std::clamp(maxNits, minPeak, kPqMaxNits)
                              : 1000.0f;
    const float maxLumPq = std::max(nitsToPq(srcPeak), 1e-5f);
    const float maxLumNorm = std::clamp(nitsToPq(targetNits) / maxLumPq, 0.0f, 1.0f);
    const float ks = std::clamp(1.5f * maxLumNorm - 0.5f, 0.0f, maxLumNorm);
    return Bt2390Params{maxLumPq, maxLumNorm, ks};
}

void softGamutCompressRec709(float& r, float& g, float& b) noexcept {
    const float minC = std::min({r, g, b});
    if (minC >= 0.0f) return;
    const float lum = std::max(0.2126f * r + 0.7152f * g + 0.0722f * b, 0.0f);
    const float denom = lum - minC;
    if (denom <= 1e-6f) {
        r = std::max(r, 0.0f);
        g = std::max(g, 0.0f);
        b = std::max(b, 0.0f);
        return;
    }
    const float t = std::clamp(lum / denom, 0.0f, 1.0f);
    r = std::max(lum + (r - lum) * t, 0.0f);
    g = std::max(lum + (g - lum) * t, 0.0f);
    b = std::max(lum + (b - lum) * t, 0.0f);
}

void toneMapBt2390ToSdr709(float& r, float& g, float& b, const Bt2390Params& p) noexcept {
    softGamutCompressRec709(r, g, b);
    const float lum = 0.2126f * r + 0.7152f * g + 0.0722f * b;
    if (lum <= 1e-6f) {
        r = g = b = 0.0f;
        return;
    }
    const float e1Norm = std::clamp(nitsToPq(lum * kSdrRefWhiteNits) / p.maxLumPq, 0.0f, 1.0f);
    float e2Norm = e1Norm;
    if (e1Norm > p.ks) {
        if ((1.0f - p.ks) > 1e-5f) {
            const float t = std::clamp((e1Norm - p.ks) / (1.0f - p.ks), 0.0f, 1.0f);
            const float t2 = t * t;
            const float t3 = t2 * t;
            e2Norm = (2.0f * t3 - 3.0f * t2 + 1.0f) * p.ks +
                     (t3 - 2.0f * t2 + t) * (1.0f - p.ks) +
                     (-2.0f * t3 + 3.0f * t2) * p.maxLumNorm;
        } else {
            e2Norm = p.maxLumNorm;
        }
    }
    const float scale = pqToLinearSdrRef(e2Norm * p.maxLumPq) / lum;
    r = std::clamp(r * scale, 0.0f, 1.0f);
    g = std::clamp(g * scale, 0.0f, 1.0f);
    b = std::clamp(b * scale, 0.0f, 1.0f);
}

void applyHdrToneMapRgba8InPlace(std::vector<uint8_t>& rgba, uint8_t hdrTransfer,
                                 uint8_t colorPrimaries, float maxNits) noexcept {
    if (hdrTransfer == kVideoTransferSdr && colorPrimaries == kVideoPrimariesBt709) {
        return;
    }

    const Bt2390Params btParams = makeBt2390Params(maxNits);
    const size_t n = rgba.size() & ~size_t(3);
    for (size_t i = 0; i < n; i += 4) {
        float r = static_cast<float>(rgba[i]) / 255.0f;
        float g = static_cast<float>(rgba[i + 1]) / 255.0f;
        float b = static_cast<float>(rgba[i + 2]) / 255.0f;

        if (hdrTransfer == kVideoTransferPq) {
            r = pqToLinearSdrRef(r);
            g = pqToLinearSdrRef(g);
            b = pqToLinearSdrRef(b);
        } else if (hdrTransfer == kVideoTransferHlg) {
            hlgToLinearSdrRef(r, g, b, colorPrimaries);
        } else {
            r = srgbToLinear(r);
            g = srgbToLinear(g);
            b = srgbToLinear(b);
        }

        convertPrimariesToRec709(r, g, b, colorPrimaries);

        if (hdrTransfer != kVideoTransferSdr) {
            toneMapBt2390ToSdr709(r, g, b, btParams);
        } else {
            softGamutCompressRec709(r, g, b);
            r = std::clamp(r, 0.0f, 1.0f);
            g = std::clamp(g, 0.0f, 1.0f);
            b = std::clamp(b, 0.0f, 1.0f);
        }

        rgba[i] = static_cast<uint8_t>(std::lround(linearToSrgb(r) * 255.0f));
        rgba[i + 1] = static_cast<uint8_t>(std::lround(linearToSrgb(g) * 255.0f));
        rgba[i + 2] = static_cast<uint8_t>(std::lround(linearToSrgb(b) * 255.0f));
    }
}

void toneMapRgba64ToRgba8(const uint16_t* srcRgba64, uint32_t w, uint32_t h, uint8_t hdrTransfer,
                          uint8_t colorPrimaries, float maxNits,
                          std::vector<uint8_t>& outRgba8) {
    const size_t pixelCount = static_cast<size_t>(w) * static_cast<size_t>(h);
    outRgba8.resize(pixelCount * 4u);
    if (srcRgba64 == nullptr || pixelCount == 0u) return;

    const Bt2390Params btParams = makeBt2390Params(maxNits);
    constexpr float kInv65535 = 1.0f / 65535.0f;
    uint8_t* dst = outRgba8.data();
    for (size_t i = 0; i < pixelCount; ++i) {
        const uint16_t* s = srcRgba64 + i * 4u;
        float r = static_cast<float>(s[0]) * kInv65535;
        float g = static_cast<float>(s[1]) * kInv65535;
        float b = static_cast<float>(s[2]) * kInv65535;

        if (hdrTransfer == kVideoTransferPq) {
            r = pqToLinearSdrRef(r);
            g = pqToLinearSdrRef(g);
            b = pqToLinearSdrRef(b);
        } else if (hdrTransfer == kVideoTransferHlg) {
            hlgToLinearSdrRef(r, g, b, colorPrimaries);
        } else {
            r = srgbToLinear(r);
            g = srgbToLinear(g);
            b = srgbToLinear(b);
        }

        convertPrimariesToRec709(r, g, b, colorPrimaries);

        if (hdrTransfer != kVideoTransferSdr) {
            toneMapBt2390ToSdr709(r, g, b, btParams);
        } else {
            softGamutCompressRec709(r, g, b);
            r = std::clamp(r, 0.0f, 1.0f);
            g = std::clamp(g, 0.0f, 1.0f);
            b = std::clamp(b, 0.0f, 1.0f);
        }

        dst[i * 4u + 0u] = static_cast<uint8_t>(std::lround(linearToSrgb(r) * 255.0f));
        dst[i * 4u + 1u] = static_cast<uint8_t>(std::lround(linearToSrgb(g) * 255.0f));
        dst[i * 4u + 2u] = static_cast<uint8_t>(std::lround(linearToSrgb(b) * 255.0f));
        dst[i * 4u + 3u] = static_cast<uint8_t>((static_cast<uint32_t>(s[3]) * 255u + 32767u) / 65535u);
    }
}

bool fillProbeInfoFromFormat(AVFormatContext* fmtCtx, int videoIdx, int audioIdx,
                             MiaoVideoProbeInfo* out) noexcept {
    if (fmtCtx == nullptr || videoIdx < 0 || out == nullptr) return false;
    std::memset(out, 0, sizeof(*out));

    const AVStream* vst = fmtCtx->streams[videoIdx];
    const AVCodecParameters* vpar = vst->codecpar;
    if (vpar == nullptr || vpar->width <= 0 || vpar->height <= 0) return false;

    const int rot = detectStreamRotationDeg(vst);
    const bool swapWh = (rot == 90 || rot == 270);
    out->width = static_cast<uint32_t>(swapWh ? vpar->height : vpar->width);
    out->height = static_cast<uint32_t>(swapWh ? vpar->width : vpar->height);
    out->rotation_deg = rot;

    int64_t durMs = 0;
    if (vst->duration != AV_NOPTS_VALUE && vst->duration > 0 && vst->time_base.den > 0) {
        durMs = av_rescale_q(vst->duration, vst->time_base, AVRational{1, 1000});
    }
    if (durMs <= 0 && fmtCtx->duration != AV_NOPTS_VALUE && fmtCtx->duration > 0) {
        durMs = fmtCtx->duration / 1000;
    }
    out->duration_ms = std::max<int64_t>(0, durMs);

    AVRational fps = av_guess_frame_rate(fmtCtx, const_cast<AVStream*>(vst), nullptr);
    if (fps.num <= 0 || fps.den <= 0 || static_cast<double>(fps.num) / fps.den > 240.0) {
        fps = vst->avg_frame_rate;
    }
    if (fps.num <= 0 || fps.den <= 0 || static_cast<double>(fps.num) / fps.den > 240.0) {
        fps = vst->r_frame_rate;
    }
    if (fps.num > 0 && fps.den > 0 && static_cast<double>(fps.num) / fps.den <= 240.0) {
        out->fps_num = fps.num;
        out->fps_den = fps.den;
    } else {
        out->fps_num = 30;
        out->fps_den = 1;
    }

    if (vst->nb_frames > 0) {
        out->frame_count = vst->nb_frames;
    } else if (out->duration_ms > 0 && out->fps_num > 0 && out->fps_den > 0) {
        const double secs = static_cast<double>(out->duration_ms) / 1000.0;
        const double rate = static_cast<double>(out->fps_num) / static_cast<double>(out->fps_den);
        out->frame_count = std::max<int64_t>(1, static_cast<int64_t>(std::llround(secs * rate)));
    }

    out->bitrate_bps = (fmtCtx->bit_rate > 0) ? fmtCtx->bit_rate
                                              : std::max<int64_t>(0, vpar->bit_rate);

    const auto pixFmt = static_cast<AVPixelFormat>(vpar->format);
    out->has_alpha = pixFmtHasAlpha(pixFmt) ? 1 : 0;
    out->color_full_range =
        resolveColorFullRange(pixFmt, vpar->color_range, AVCOL_RANGE_UNSPECIFIED) ? 1 : 0;
    out->color_matrix = classifyColorMatrix(vpar->color_space, vpar->width, vpar->height);

    copyTrunc(out->video_codec, sizeof(out->video_codec), avcodec_get_name(vpar->codec_id));
    copyTrunc(out->pix_fmt, sizeof(out->pix_fmt), av_get_pix_fmt_name(pixFmt));
    copyTrunc(out->color_primaries, sizeof(out->color_primaries),
              av_color_primaries_name(vpar->color_primaries));
    copyTrunc(out->color_trc, sizeof(out->color_trc),
              av_color_transfer_name(vpar->color_trc));

    if (audioIdx >= 0 && audioIdx < static_cast<int>(fmtCtx->nb_streams)) {
        const AVCodecParameters* apar = fmtCtx->streams[audioIdx]->codecpar;
        if (apar != nullptr) {
            out->has_audio = 1;
            out->audio_channels = apar->ch_layout.nb_channels;
            out->audio_sample_rate = apar->sample_rate;
            copyTrunc(out->audio_codec, sizeof(out->audio_codec), avcodec_get_name(apar->codec_id));
        }
    }
    return true;
}

void rotateRgba8(const uint8_t* src, uint32_t srcW, uint32_t srcH, int rotDeg,
                 std::vector<uint8_t>& dst, uint32_t& dstW, uint32_t& dstH) {
    const int rot = ((rotDeg % 360) + 360) % 360;
    if (rot == 0) {
        dstW = srcW;
        dstH = srcH;
        dst.assign(src, src + static_cast<size_t>(srcW) * srcH * 4);
        return;
    }
    if (rot == 180) {
        dstW = srcW;
        dstH = srcH;
        dst.resize(static_cast<size_t>(dstW) * dstH * 4);
        for (uint32_t y = 0; y < srcH; ++y) {
            const uint32_t dy = srcH - 1 - y;
            for (uint32_t x = 0; x < srcW; ++x) {
                const uint32_t dx = srcW - 1 - x;
                std::memcpy(&dst[(static_cast<size_t>(dy) * dstW + dx) * 4],
                            &src[(static_cast<size_t>(y) * srcW + x) * 4], 4);
            }
        }
        return;
    }
    dstW = srcH;
    dstH = srcW;
    dst.resize(static_cast<size_t>(dstW) * dstH * 4);
    if (rot == 90) {
        for (uint32_t y = 0; y < srcH; ++y) {
            const uint32_t dx = srcH - 1 - y;
            for (uint32_t x = 0; x < srcW; ++x) {
                const uint32_t dy = x;
                std::memcpy(&dst[(static_cast<size_t>(dy) * dstW + dx) * 4],
                            &src[(static_cast<size_t>(y) * srcW + x) * 4], 4);
            }
        }
    } else {
        // 270 deg CW
        for (uint32_t y = 0; y < srcH; ++y) {
            const uint32_t dx = y;
            for (uint32_t x = 0; x < srcW; ++x) {
                const uint32_t dy = srcW - 1 - x;
                std::memcpy(&dst[(static_cast<size_t>(dy) * dstW + dx) * 4],
                            &src[(static_cast<size_t>(y) * srcW + x) * 4], 4);
            }
        }
    }
}

namespace {

int findPrimaryVideoStream(AVFormatContext* fmtCtx) noexcept {
    // 优先跳过封面附带图（APIC / attached pic），选择真正视频轨道
    int best = av_find_best_stream(fmtCtx, AVMEDIA_TYPE_VIDEO, -1, -1, nullptr, 0);
    if (best >= 0 && (fmtCtx->streams[best]->disposition & AV_DISPOSITION_ATTACHED_PIC) == 0) {
        return best;
    }
    for (unsigned i = 0; i < fmtCtx->nb_streams; ++i) {
        const AVStream* st = fmtCtx->streams[i];
        if (st->codecpar->codec_type == AVMEDIA_TYPE_VIDEO &&
            (st->disposition & AV_DISPOSITION_ATTACHED_PIC) == 0) {
            return static_cast<int>(i);
        }
    }
    return best;
}

bool decodeSingleFrameToRgba(AVFormatContext* fmtCtx, AVCodecContext* decCtx, int videoIdx,
                             int64_t seekTargetMs, uint32_t maxEdge, int rotDeg,
                             std::vector<uint8_t>& outRgba, uint32_t& outW, uint32_t& outH) {
    AVStream* vst = fmtCtx->streams[videoIdx];
    if (seekTargetMs > 0 && vst->time_base.den > 0) {
        const int64_t seekTs = av_rescale_q(seekTargetMs, AVRational{1, 1000}, vst->time_base);
        av_seek_frame(fmtCtx, videoIdx, seekTs, AVSEEK_FLAG_BACKWARD);
        avcodec_flush_buffers(decCtx);
    }

    AVPacket* pkt = av_packet_alloc();
    AVFrame* frame = av_frame_alloc();
    if (pkt == nullptr || frame == nullptr) {
        av_packet_free(&pkt);
        av_frame_free(&frame);
        return false;
    }

    bool gotFrame = false;
    int packetsTried = 0;
    constexpr int kMaxPacketsToScan = 240;

    auto receiveFirst = [&]() -> bool {
        while (true) {
            const int rr = avcodec_receive_frame(decCtx, frame);
            if (rr == 0) {
                return true;
            }
            if (rr == AVERROR(EAGAIN) || rr == AVERROR_EOF) {
                return false;
            }
            return false;
        }
    };

    while (packetsTried < kMaxPacketsToScan && av_read_frame(fmtCtx, pkt) >= 0) {
        if (pkt->stream_index == videoIdx) {
            ++packetsTried;
            if (avcodec_send_packet(decCtx, pkt) >= 0) {
                if (receiveFirst()) {
                    gotFrame = true;
                    av_packet_unref(pkt);
                    break;
                }
            }
        }
        av_packet_unref(pkt);
    }
    if (!gotFrame) {
        avcodec_send_packet(decCtx, nullptr);
        gotFrame = receiveFirst();
    }

    bool ok = false;
    if (gotFrame && frame->width > 0 && frame->height > 0) {
        uint32_t scaledW = static_cast<uint32_t>(frame->width);
        uint32_t scaledH = static_cast<uint32_t>(frame->height);
        if (maxEdge > 0 && std::max(scaledW, scaledH) > maxEdge) {
            const double ratio = static_cast<double>(maxEdge) /
                                 static_cast<double>(std::max(scaledW, scaledH));
            scaledW = std::max<uint32_t>(1, static_cast<uint32_t>(std::llround(scaledW * ratio)));
            scaledH = std::max<uint32_t>(1, static_cast<uint32_t>(std::llround(scaledH * ratio)));
        }

        const auto rawFmt = static_cast<AVPixelFormat>(frame->format);
        const AVPixelFormat normFmt = normalizeDeprecatedYuvj(rawFmt);
        const AVCodecParameters* vpar = vst->codecpar;
        const uint8_t colorMatrix = resolveColorMatrix(
            frame->colorspace, vpar ? vpar->color_space : AVCOL_SPC_UNSPECIFIED, frame->width,
            frame->height);
        const bool fullRange = resolveColorFullRange(
            rawFmt, frame->color_range, vpar ? vpar->color_range : AVCOL_RANGE_UNSPECIFIED);
        const uint8_t hdrTransfer = resolveHdrTransfer(
            frame->color_trc, vpar ? vpar->color_trc : AVCOL_TRC_UNSPECIFIED);
        const uint8_t colorPrimaries = resolveColorPrimaries(
            frame->color_primaries, vpar ? vpar->color_primaries : AVCOL_PRI_UNSPECIFIED);
        MiaoVideoHdrMetadata hdrMeta{};
        extractStreamHdrMetadata(vst, frame, &hdrMeta);

        const int cs = swsCsFromColorMatrix(colorMatrix);
        const int srcRange = fullRange ? 1 : 0;
        const int* coeffs = sws_getCoefficients(cs);

        // HDR 或 >8-bit 宽色域视频先转换至 16-bit RGBA64LE 再执行 BT.2390 色调映射，彻底消除 10-bit PQ/HLG 缩略图色带
        const bool useHighPrecision =
            (hdrTransfer != kVideoTransferSdr) ||
            (pixFmtBitDepth(normFmt) > 8u && colorPrimaries != kVideoPrimariesBt709);
        if (useHighPrecision) {
            SwsContext* sws16 = sws_getContext(
                frame->width, frame->height, normFmt, static_cast<int>(scaledW),
                static_cast<int>(scaledH), AV_PIX_FMT_RGBA64LE, SWS_BILINEAR, nullptr, nullptr,
                nullptr);
            if (sws16 != nullptr) {
                sws_setColorspaceDetails(sws16, coeffs, srcRange,
                                         sws_getCoefficients(SWS_CS_ITU709), 1, 0, 1 << 16,
                                         1 << 16);
                std::vector<uint16_t> rawRgba64(static_cast<size_t>(scaledW) * scaledH * 4u);
                uint8_t* dstData[4] = {reinterpret_cast<uint8_t*>(rawRgba64.data()), nullptr,
                                       nullptr, nullptr};
                int dstLinesize[4] = {static_cast<int>(scaledW * 8u), 0, 0, 0};
                const int hOut = sws_scale(sws16, frame->data, frame->linesize, 0, frame->height,
                                           dstData, dstLinesize);
                sws_freeContext(sws16);
                if (hOut > 0) {
                    std::vector<uint8_t> rawRgba;
                    toneMapRgba64ToRgba8(rawRgba64.data(), scaledW, scaledH, hdrTransfer,
                                         colorPrimaries, hdrMeta.effective_max_nits, rawRgba);
                    rotateRgba8(rawRgba.data(), scaledW, scaledH, rotDeg, outRgba, outW, outH);
                    ok = !outRgba.empty();
                }
            }
        }

        if (!ok) {
            SwsContext* sws = sws_getContext(
                frame->width, frame->height, normFmt, static_cast<int>(scaledW),
                static_cast<int>(scaledH), AV_PIX_FMT_RGBA, SWS_BILINEAR, nullptr, nullptr,
                nullptr);
            if (sws != nullptr) {
                sws_setColorspaceDetails(sws, coeffs, srcRange,
                                         sws_getCoefficients(SWS_CS_ITU709), 1, 0, 1 << 16,
                                         1 << 16);

                std::vector<uint8_t> rawRgba(static_cast<size_t>(scaledW) * scaledH * 4u);
                uint8_t* dstData[4] = {rawRgba.data(), nullptr, nullptr, nullptr};
                int dstLinesize[4] = {static_cast<int>(scaledW * 4u), 0, 0, 0};
                const int hOut = sws_scale(sws, frame->data, frame->linesize, 0, frame->height,
                                           dstData, dstLinesize);
                sws_freeContext(sws);
                if (hOut > 0) {
                    applyHdrToneMapRgba8InPlace(rawRgba, hdrTransfer, colorPrimaries,
                                                hdrMeta.effective_max_nits);
                    rotateRgba8(rawRgba.data(), scaledW, scaledH, rotDeg, outRgba, outW, outH);
                    ok = !outRgba.empty();
                }
            }
        }
    }

    av_packet_free(&pkt);
    av_frame_free(&frame);
    return ok;
}

}  // namespace

}  // namespace miaopic::video_internal

extern "C" {

MIAOPIC_VIDEO_API uint32_t miaopic_video_abi_version(void) {
    return MIAOPIC_VIDEO_ABI_VERSION;
}

MIAOPIC_VIDEO_API int32_t miaopic_video_probe(const char* path_utf8,
                                              MiaoVideoProbeInfo* out_info) {
    if (path_utf8 == nullptr || path_utf8[0] == '\0' || out_info == nullptr) {
        return -1;
    }
    av_log_set_level(AV_LOG_QUIET);

    AVFormatContext* fmtCtx = nullptr;
    if (avformat_open_input(&fmtCtx, path_utf8, nullptr, nullptr) < 0 || fmtCtx == nullptr) {
        return -2;
    }
    if (avformat_find_stream_info(fmtCtx, nullptr) < 0) {
        avformat_close_input(&fmtCtx);
        return -3;
    }

    const int videoIdx = miaopic::video_internal::findPrimaryVideoStream(fmtCtx);
    const int audioIdx = av_find_best_stream(fmtCtx, AVMEDIA_TYPE_AUDIO, -1, -1, nullptr, 0);
    const bool ok =
        miaopic::video_internal::fillProbeInfoFromFormat(fmtCtx, videoIdx, audioIdx, out_info);
    avformat_close_input(&fmtCtx);
    return ok ? 0 : -4;
}

MIAOPIC_VIDEO_API int32_t miaopic_video_extract_frame_rgba(
    const char* path_utf8, int64_t target_ms, uint32_t max_edge, MiaoVideoProbeInfo* out_info,
    uint8_t** out_rgba, uint32_t* out_width, uint32_t* out_height, size_t* out_len) {
    if (path_utf8 == nullptr || path_utf8[0] == '\0' || out_rgba == nullptr ||
        out_width == nullptr || out_height == nullptr || out_len == nullptr) {
        return -1;
    }
    *out_rgba = nullptr;
    *out_width = 0;
    *out_height = 0;
    *out_len = 0;

    av_log_set_level(AV_LOG_QUIET);

    AVFormatContext* fmtCtx = nullptr;
    if (avformat_open_input(&fmtCtx, path_utf8, nullptr, nullptr) < 0 || fmtCtx == nullptr) {
        return -2;
    }
    if (avformat_find_stream_info(fmtCtx, nullptr) < 0) {
        avformat_close_input(&fmtCtx);
        return -3;
    }

    const int videoIdx = miaopic::video_internal::findPrimaryVideoStream(fmtCtx);
    const int audioIdx = av_find_best_stream(fmtCtx, AVMEDIA_TYPE_AUDIO, -1, -1, nullptr, 0);
    MiaoVideoProbeInfo info{};
    if (!miaopic::video_internal::fillProbeInfoFromFormat(fmtCtx, videoIdx, audioIdx, &info)) {
        avformat_close_input(&fmtCtx);
        return -4;
    }
    if (out_info != nullptr) {
        *out_info = info;
    }

    const AVStream* vst = fmtCtx->streams[videoIdx];
    const AVCodec* dec = avcodec_find_decoder(vst->codecpar->codec_id);
    if (dec == nullptr) {
        avformat_close_input(&fmtCtx);
        return -5;
    }

    AVCodecContext* decCtx = avcodec_alloc_context3(dec);
    if (decCtx == nullptr) {
        avformat_close_input(&fmtCtx);
        return -6;
    }
    if (avcodec_parameters_to_context(decCtx, vst->codecpar) < 0) {
        avcodec_free_context(&decCtx);
        avformat_close_input(&fmtCtx);
        return -7;
    }
    decCtx->thread_count = 2;
    if (avcodec_open2(decCtx, dec, nullptr) < 0) {
        avcodec_free_context(&decCtx);
        avformat_close_input(&fmtCtx);
        return -8;
    }

    int64_t effectiveMs = target_ms;
    if (effectiveMs < 0) {
        if (info.duration_ms > 500) {
            effectiveMs = std::min<int64_t>(info.duration_ms / 10, 2000);
        } else {
            effectiveMs = 0;
        }
    }

    std::vector<uint8_t> rgba;
    uint32_t w = 0;
    uint32_t h = 0;
    bool ok = miaopic::video_internal::decodeSingleFrameToRgba(
        fmtCtx, decCtx, videoIdx, effectiveMs, max_edge, info.rotation_deg, rgba, w, h);

    if (!ok && effectiveMs > 0) {
        // 回退至第 0 帧
        av_seek_frame(fmtCtx, videoIdx, 0, AVSEEK_FLAG_BACKWARD);
        avcodec_flush_buffers(decCtx);
        ok = miaopic::video_internal::decodeSingleFrameToRgba(
            fmtCtx, decCtx, videoIdx, 0, max_edge, info.rotation_deg, rgba, w, h);
    }

    avcodec_free_context(&decCtx);
    avformat_close_input(&fmtCtx);

    if (!ok || rgba.empty()) {
        return -9;
    }

    auto* buf = static_cast<uint8_t*>(std::malloc(rgba.size()));
    if (buf == nullptr) {
        return -10;
    }
    std::memcpy(buf, rgba.data(), rgba.size());
    *out_rgba = buf;
    *out_width = w;
    *out_height = h;
    *out_len = rgba.size();
    return 0;
}

MIAOPIC_VIDEO_API void miaopic_video_free_buffer(uint8_t* ptr) {
    std::free(ptr);
}

}  // extern "C"
