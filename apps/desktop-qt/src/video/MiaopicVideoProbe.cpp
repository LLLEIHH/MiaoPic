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
#include <libavutil/imgutils.h>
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

void applyHdrToneMapRgba8InPlace(std::vector<uint8_t>& rgba, uint8_t hdrTransfer,
                                 uint8_t colorPrimaries) noexcept {
    if (hdrTransfer == kVideoTransferSdr && colorPrimaries == kVideoPrimariesBt709) {
        return;
    }

    auto srgbToLin = [](float c) noexcept -> float {
        return (c <= 0.04045f) ? (c / 12.92f) : std::pow((c + 0.055f) / 1.055f, 2.4f);
    };
    auto linToSrgb = [](float c) noexcept -> float {
        c = std::clamp(c, 0.0f, 1.0f);
        return (c <= 0.0031308f) ? (c * 12.92f)
                                 : (1.055f * std::pow(c, 1.0f / 2.4f) - 0.055f);
    };
    auto pqToLin = [](float e) noexcept -> float {
        constexpr float m1 = 0.1593017578125f;
        constexpr float m2 = 78.84375f;
        constexpr float c1 = 0.8359375f;
        constexpr float c2 = 18.8515625f;
        constexpr float c3 = 18.6875f;
        const float p = std::pow(std::clamp(e, 0.0f, 1.0f), 1.0f / m2);
        const float num = std::max(p - c1, 0.0f);
        const float den = std::max(c2 - c3 * p, 1e-6f);
        return std::pow(num / den, 1.0f / m1) * (10000.0f / 203.0f);
    };
    auto hlgInvOetf = [](float e) noexcept -> float {
        constexpr float a = 0.17883277f;
        constexpr float b = 0.28466892f;
        constexpr float c = 0.55991073f;
        const float x = std::clamp(e, 0.0f, 1.0f);
        return (x <= 0.5f) ? ((x * x) / 3.0f) : ((std::exp((x - c) / a) + b) / 12.0f);
    };

    const size_t n = rgba.size() & ~size_t(3);
    for (size_t i = 0; i < n; i += 4) {
        float r = static_cast<float>(rgba[i]) / 255.0f;
        float g = static_cast<float>(rgba[i + 1]) / 255.0f;
        float b = static_cast<float>(rgba[i + 2]) / 255.0f;

        if (hdrTransfer == kVideoTransferPq) {
            r = pqToLin(r);
            g = pqToLin(g);
            b = pqToLin(b);
        } else if (hdrTransfer == kVideoTransferHlg) {
            const float er = hlgInvOetf(r);
            const float eg = hlgInvOetf(g);
            const float eb = hlgInvOetf(b);
            const float ys = (colorPrimaries == kVideoPrimariesBt2020)
                                 ? (0.2627f * er + 0.6780f * eg + 0.0593f * eb)
                                 : (0.2126f * er + 0.7152f * eg + 0.0722f * eb);
            const float gain = std::pow(std::max(ys, 1e-6f), 0.2f) * (1000.0f / 203.0f);
            r = er * gain;
            g = eg * gain;
            b = eb * gain;
        } else {
            r = srgbToLin(r);
            g = srgbToLin(g);
            b = srgbToLin(b);
        }

        float r709 = r, g709 = g, b709 = b;
        if (colorPrimaries == kVideoPrimariesBt2020) {
            r709 = 1.660491f * r - 0.587641f * g - 0.072850f * b;
            g709 = -0.124550f * r + 1.132900f * g - 0.008349f * b;
            b709 = -0.018151f * r - 0.100579f * g + 1.118730f * b;
        } else if (colorPrimaries == kVideoPrimariesDisplayP3) {
            r709 = 1.224940f * r - 0.224940f * g;
            g709 = -0.042057f * r + 1.042057f * g;
            b709 = -0.019638f * r - 0.078636f * g + 1.098274f * b;
        }

        r709 = std::max(r709, 0.0f);
        g709 = std::max(g709, 0.0f);
        b709 = std::max(b709, 0.0f);

        if (hdrTransfer != kVideoTransferSdr) {
            const float lum = 0.2126f * r709 + 0.7152f * g709 + 0.0722f * b709;
            if (lum > 0.75f) {
                const float t = lum - 0.75f;
                const float mappedLum = 0.75f + 0.25f * (t / (t + 0.25f));
                const float scale = mappedLum / std::max(lum, 1e-6f);
                r709 *= scale;
                g709 *= scale;
                b709 *= scale;
                const float maxC = std::max({r709, g709, b709});
                if (maxC > 1.0f) {
                    const float desat = std::clamp((maxC - 1.0f) / std::max(maxC, 1e-6f), 0.0f, 1.0f);
                    r709 = r709 + (mappedLum - r709) * desat;
                    g709 = g709 + (mappedLum - g709) * desat;
                    b709 = b709 + (mappedLum - b709) * desat;
                }
            }
        }

        rgba[i] = static_cast<uint8_t>(std::lround(linToSrgb(r709) * 255.0f));
        rgba[i + 1] = static_cast<uint8_t>(std::lround(linToSrgb(g709) * 255.0f));
        rgba[i + 2] = static_cast<uint8_t>(std::lround(linToSrgb(b709) * 255.0f));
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

        SwsContext* sws = sws_getContext(
            frame->width, frame->height, normFmt, static_cast<int>(scaledW),
            static_cast<int>(scaledH), AV_PIX_FMT_RGBA, SWS_BILINEAR, nullptr, nullptr, nullptr);
        if (sws != nullptr) {
            const int cs = swsCsFromColorMatrix(colorMatrix);
            const int srcRange = fullRange ? 1 : 0;
            const int* coeffs = sws_getCoefficients(cs);
            sws_setColorspaceDetails(sws, coeffs, srcRange, sws_getCoefficients(SWS_CS_ITU709), 1,
                                     0, 1 << 16, 1 << 16);

            std::vector<uint8_t> rawRgba(static_cast<size_t>(scaledW) * scaledH * 4);
            uint8_t* dstData[4] = {rawRgba.data(), nullptr, nullptr, nullptr};
            int dstLinesize[4] = {static_cast<int>(scaledW * 4), 0, 0, 0};
            const int hOut = sws_scale(sws, frame->data, frame->linesize, 0, frame->height, dstData,
                                       dstLinesize);
            sws_freeContext(sws);
            if (hOut > 0) {
                applyHdrToneMapRgba8InPlace(rawRgba, hdrTransfer, colorPrimaries);
                rotateRgba8(rawRgba.data(), scaledW, scaledH, rotDeg, outRgba, outW, outH);
                ok = !outRgba.empty();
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
