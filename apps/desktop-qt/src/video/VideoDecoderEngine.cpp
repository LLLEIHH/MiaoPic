#include "video/VideoDecoderEngine.h"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <condition_variable>
#include <cstddef>
#include <cstdlib>
#include <cstring>
#include <deque>
#include <mutex>
#include <thread>

#include "video/MiaopicVideoInternal.h"
#include "video/WasapiAudioOutput.h"

#if defined(_MSC_VER)
#pragma warning(push)
#pragma warning(disable : 4244 4267 4996)
#endif
extern "C" {
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/avutil.h>
#include <libavutil/channel_layout.h>
#include <libavutil/hwcontext.h>
#include <libavutil/imgutils.h>
#include <libavutil/pixdesc.h>
#include <libswresample/swresample.h>
#include <libswscale/swscale.h>
}
#if defined(_MSC_VER)
#pragma warning(pop)
#endif

namespace miaopic {

namespace {

using SteadyClock = std::chrono::steady_clock;

constexpr size_t kMaxHistoryFrames = 48;
constexpr size_t kMaxHistoryBytes = 256u * 1024u * 1024u;
constexpr int64_t kMaxAudioBufferAheadMs = 260;

double rationalToFps(int32_t num, int32_t den) noexcept {
    if (num <= 0 || den <= 0) return 30.0;
    const double v = static_cast<double>(num) / static_cast<double>(den);
    return (v > 0.1 && v <= 240.0) ? v : 30.0;
}

int64_t ptsToMs(int64_t ts, AVRational tb) noexcept {
    if (ts == AV_NOPTS_VALUE || tb.den <= 0) return 0;
    return av_rescale_q(ts, tb, AVRational{1, 1000});
}

int64_t msToPts(int64_t ms, AVRational tb) noexcept {
    if (tb.num <= 0 || tb.den <= 0) return 0;
    return av_rescale_q(ms, AVRational{1, 1000}, tb);
}

void premultiplyRgba8InPlace(std::vector<uint8_t>& rgba) noexcept {
    const size_t n = rgba.size() / 4;
    uint8_t* p = rgba.data();
    for (size_t i = 0; i < n; ++i) {
        const uint32_t a = p[3];
        if (a == 0) {
            p[0] = p[1] = p[2] = 0;
        } else if (a < 255) {
            p[0] = static_cast<uint8_t>((static_cast<uint32_t>(p[0]) * a + 127u) / 255u);
            p[1] = static_cast<uint8_t>((static_cast<uint32_t>(p[1]) * a + 127u) / 255u);
            p[2] = static_cast<uint8_t>((static_cast<uint32_t>(p[2]) * a + 127u) / 255u);
        }
        p += 4;
    }
}

void unpremultiplyRgba8InPlace(std::vector<uint8_t>& rgba) noexcept {
    const size_t n = rgba.size() / 4;
    uint8_t* p = rgba.data();
    for (size_t i = 0; i < n; ++i) {
        const uint32_t a = p[3];
        if (a > 0 && a < 255) {
            p[0] = static_cast<uint8_t>(std::min<uint32_t>(255u, (p[0] * 255u + a / 2u) / a));
            p[1] = static_cast<uint8_t>(std::min<uint32_t>(255u, (p[1] * 255u + a / 2u) / a));
            p[2] = static_cast<uint8_t>(std::min<uint32_t>(255u, (p[2] * 255u + a / 2u) / a));
        }
        p += 4;
    }
}

void mirrorRgba8(std::vector<uint8_t>& rgba, uint32_t w, uint32_t h, bool mx, bool my) {
    if (!mx && !my) return;
    if (mx) {
        for (uint32_t y = 0; y < h; ++y) {
            uint8_t* row = rgba.data() + static_cast<size_t>(y) * w * 4;
            for (uint32_t x = 0; x < w / 2; ++x) {
                uint8_t* a = row + static_cast<size_t>(x) * 4;
                uint8_t* b = row + static_cast<size_t>(w - 1 - x) * 4;
                for (int c = 0; c < 4; ++c) std::swap(a[c], b[c]);
            }
        }
    }
    if (my) {
        const size_t rowBytes = static_cast<size_t>(w) * 4;
        std::vector<uint8_t> tmp(rowBytes);
        for (uint32_t y = 0; y < h / 2; ++y) {
            uint8_t* a = rgba.data() + static_cast<size_t>(y) * rowBytes;
            uint8_t* b = rgba.data() + static_cast<size_t>(h - 1 - y) * rowBytes;
            std::memcpy(tmp.data(), a, rowBytes);
            std::memcpy(a, b, rowBytes);
            std::memcpy(b, tmp.data(), rowBytes);
        }
    }
}

inline uint16_t readU16Le(const uint8_t* p) noexcept {
    return static_cast<uint16_t>(static_cast<uint16_t>(p[0]) |
                                 (static_cast<uint16_t>(p[1]) << 8));
}

void rotateRgba16f(const uint16_t* src, uint32_t srcW, uint32_t srcH, int rotDeg,
                   std::vector<uint16_t>& dst, uint32_t& dstW, uint32_t& dstH) {
    const int rot = ((rotDeg % 360) + 360) % 360;
    if (rot == 0) {
        dstW = srcW;
        dstH = srcH;
        dst.assign(src, src + static_cast<size_t>(srcW) * srcH * 4u);
        return;
    }
    if (rot == 180) {
        dstW = srcW;
        dstH = srcH;
        dst.resize(static_cast<size_t>(dstW) * dstH * 4u);
        for (uint32_t y = 0; y < srcH; ++y) {
            const uint32_t dy = srcH - 1u - y;
            for (uint32_t x = 0; x < srcW; ++x) {
                const uint32_t dx = srcW - 1u - x;
                std::memcpy(&dst[(static_cast<size_t>(dy) * dstW + dx) * 4u],
                            &src[(static_cast<size_t>(y) * srcW + x) * 4u], 8u);
            }
        }
        return;
    }
    dstW = srcH;
    dstH = srcW;
    dst.resize(static_cast<size_t>(dstW) * dstH * 4u);
    if (rot == 90) {
        for (uint32_t y = 0; y < srcH; ++y) {
            const uint32_t dx = srcH - 1u - y;
            for (uint32_t x = 0; x < srcW; ++x) {
                const uint32_t dy = x;
                std::memcpy(&dst[(static_cast<size_t>(dy) * dstW + dx) * 4u],
                            &src[(static_cast<size_t>(y) * srcW + x) * 4u], 8u);
            }
        }
    } else {
        for (uint32_t y = 0; y < srcH; ++y) {
            const uint32_t dx = y;
            for (uint32_t x = 0; x < srcW; ++x) {
                const uint32_t dy = srcW - 1u - x;
                std::memcpy(&dst[(static_cast<size_t>(dy) * dstW + dx) * 4u],
                            &src[(static_cast<size_t>(y) * srcW + x) * 4u], 8u);
            }
        }
    }
}

void mirrorRgba16f(std::vector<uint16_t>& rgba16f, uint32_t w, uint32_t h, bool mx, bool my) {
    if (!mx && !my) return;
    if (mx) {
        for (uint32_t y = 0; y < h; ++y) {
            uint16_t* row = rgba16f.data() + static_cast<size_t>(y) * w * 4u;
            for (uint32_t x = 0; x < w / 2u; ++x) {
                uint16_t* a = row + static_cast<size_t>(x) * 4u;
                uint16_t* b = row + static_cast<size_t>(w - 1u - x) * 4u;
                for (int c = 0; c < 4; ++c) std::swap(a[c], b[c]);
            }
        }
    }
    if (my) {
        const size_t rowHalfs = static_cast<size_t>(w) * 4u;
        const size_t rowBytes = rowHalfs * sizeof(uint16_t);
        std::vector<uint16_t> tmp(rowHalfs);
        for (uint32_t y = 0; y < h / 2u; ++y) {
            uint16_t* a = rgba16f.data() + static_cast<size_t>(y) * rowHalfs;
            uint16_t* b = rgba16f.data() + static_cast<size_t>(h - 1u - y) * rowHalfs;
            std::memcpy(tmp.data(), a, rowBytes);
            std::memcpy(a, b, rowBytes);
            std::memcpy(b, tmp.data(), rowBytes);
        }
    }
}

enum class CmdType : uint8_t {
    Open,
    Close,
    Play,
    Pause,
    TogglePlay,
    BeginScrub,
    EndScrub,
    SeekAccurate,
    StepForward,
    StepBackward,
};

struct EngineCmd {
    CmdType type = CmdType::Close;
    std::string path;
    int64_t targetMs = 0;
    bool flag = false;
};

}  // namespace

struct VideoDecoderEngine::Impl {
    explicit Impl(VideoEngineCallbacks cbs) : callbacks(std::move(cbs)) {
        worker = std::thread([this]() { runLoop(); });
    }

    ~Impl() {
        {
            std::lock_guard<std::mutex> lk(cmdMu);
            shuttingDown = true;
            cmdQueue.clear();
            hasPendingScrub = false;
        }
        cmdCv.notify_all();
        if (worker.joinable()) {
            worker.join();
        }
    }

    void enqueue(EngineCmd cmd) {
        {
            std::lock_guard<std::mutex> lk(cmdMu);
            if (shuttingDown) return;
            if (cmd.type == CmdType::Open || cmd.type == CmdType::Close) {
                cmdQueue.clear();
                hasPendingScrub = false;
            } else if (cmd.type == CmdType::EndScrub || cmd.type == CmdType::SeekAccurate) {
                hasPendingScrub = false;
            }
            cmdQueue.push_back(std::move(cmd));
        }
        cmdCv.notify_one();
    }

    void requestScrubPreview(int64_t ms) {
        {
            std::lock_guard<std::mutex> lk(cmdMu);
            if (shuttingDown) return;
            pendingScrubMs = std::max<int64_t>(0, ms);
            hasPendingScrub = true;
        }
        cmdCv.notify_one();
    }

    std::shared_ptr<const DecodedVideoFrame> getCurrentFrame() const {
        std::lock_guard<std::mutex> lk(frameMu);
        return publishedFrame;
    }

    MiaoVideoHdrMetadata getHdrMetadata() const {
        std::lock_guard<std::mutex> lk(frameMu);
        return hdrMeta;
    }

    // ---- FFmpeg 资源（仅 worker 线程访问） ----
    void closeMediaOnWorker() {
        audioOut.close();
        if (swsCtx != nullptr) {
            sws_freeContext(swsCtx);
            swsCtx = nullptr;
            swsSrcW = swsSrcH = 0;
            swsSrcFmt = AV_PIX_FMT_NONE;
            swsDstFmt = AV_PIX_FMT_NONE;
            swsColorMatrix = 0xFF;
            swsFullRange = false;
        }
        if (swrCtx != nullptr) {
            swr_free(&swrCtx);
        }
        if (audioDecCtx != nullptr) {
            avcodec_free_context(&audioDecCtx);
        }
        if (videoDecCtx != nullptr) {
            avcodec_free_context(&videoDecCtx);
        }
        if (hwDevCtx != nullptr) {
            av_buffer_unref(&hwDevCtx);
        }
        if (fmtCtx != nullptr) {
            avformat_close_input(&fmtCtx);
        }
        videoStreamIdx = -1;
        audioStreamIdx = -1;
        hwPixFmt = AV_PIX_FMT_NONE;
        isOpen = false;
        isPlaying = false;
        isEof = false;
        isScrubbing = false;
        resumeAfterScrub = false;
        decoderDesynced = false;
        demuxEof = false;
        history.clear();
        historyBytes = 0;
        historyCursor = 0;
        lookahead.clear();
        pendingAudioPkts.clear();
        probeInfo = {};
        workerHdrMeta = {};
        hasFrameHdrMeta = false;
        {
            std::lock_guard<std::mutex> lk(frameMu);
            publishedFrame.reset();
            hdrMeta = {};
        }
    }

    bool openVideoDecoderOnWorker(bool allowHw) {
        if (videoDecCtx != nullptr) {
            avcodec_free_context(&videoDecCtx);
        }
        if (hwDevCtx != nullptr) {
            av_buffer_unref(&hwDevCtx);
        }
        hwPixFmt = AV_PIX_FMT_NONE;

        const AVStream* vst = fmtCtx->streams[videoStreamIdx];
        const AVCodec* dec = avcodec_find_decoder(vst->codecpar->codec_id);
        if (dec == nullptr) return false;

        videoDecCtx = avcodec_alloc_context3(dec);
        if (videoDecCtx == nullptr) return false;
        if (avcodec_parameters_to_context(videoDecCtx, vst->codecpar) < 0) {
            avcodec_free_context(&videoDecCtx);
            return false;
        }

        const bool wantHw = allowHw && (probeInfo.has_alpha == 0);
        if (wantHw) {
            for (int i = 0;; ++i) {
                const AVCodecHWConfig* cfg = avcodec_get_hw_config(dec, i);
                if (cfg == nullptr) break;
                if ((cfg->methods & AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX) != 0 &&
                    cfg->device_type == AV_HWDEVICE_TYPE_D3D11VA) {
                    if (av_hwdevice_ctx_create(&hwDevCtx, AV_HWDEVICE_TYPE_D3D11VA, nullptr,
                                               nullptr, 0) >= 0 &&
                        hwDevCtx != nullptr) {
                        videoDecCtx->hw_device_ctx = av_buffer_ref(hwDevCtx);
                        hwPixFmt = cfg->pix_fmt;
                    }
                    break;
                }
            }
        }

        if (hwDevCtx == nullptr) {
            const unsigned cores = std::max(2u, std::min(8u, std::thread::hardware_concurrency()));
            videoDecCtx->thread_count = static_cast<int>(cores);
        } else {
            videoDecCtx->thread_count = 1;
        }

        if (avcodec_open2(videoDecCtx, dec, nullptr) < 0) {
            avcodec_free_context(&videoDecCtx);
            if (hwDevCtx != nullptr) av_buffer_unref(&hwDevCtx);
            hwPixFmt = AV_PIX_FMT_NONE;
            return false;
        }
        return true;
    }

    bool openMediaOnWorker(const std::string& pathUtf8, bool autoPlay) {
        closeMediaOnWorker();
        if (pathUtf8.empty()) {
            emitState();
            return false;
        }

        av_log_set_level(AV_LOG_QUIET);

        if (avformat_open_input(&fmtCtx, pathUtf8.c_str(), nullptr, nullptr) < 0 ||
            fmtCtx == nullptr) {
            emitError("无法打开视频文件（可能文件已移动或封装损坏）");
            return false;
        }
        if (avformat_find_stream_info(fmtCtx, nullptr) < 0) {
            closeMediaOnWorker();
            emitError("无法读取视频流信息");
            return false;
        }

        videoStreamIdx = av_find_best_stream(fmtCtx, AVMEDIA_TYPE_VIDEO, -1, -1, nullptr, 0);
        if (videoStreamIdx >= 0 &&
            (fmtCtx->streams[videoStreamIdx]->disposition & AV_DISPOSITION_ATTACHED_PIC) != 0) {
            videoStreamIdx = -1;
            for (unsigned i = 0; i < fmtCtx->nb_streams; ++i) {
                if (fmtCtx->streams[i]->codecpar->codec_type == AVMEDIA_TYPE_VIDEO &&
                    (fmtCtx->streams[i]->disposition & AV_DISPOSITION_ATTACHED_PIC) == 0) {
                    videoStreamIdx = static_cast<int>(i);
                    break;
                }
            }
        }
        if (videoStreamIdx < 0) {
            closeMediaOnWorker();
            emitError("文件中未找到有效的视频轨道");
            return false;
        }

        audioStreamIdx = av_find_best_stream(fmtCtx, AVMEDIA_TYPE_AUDIO, -1, -1, nullptr, 0);
        if (!video_internal::fillProbeInfoFromFormat(fmtCtx, videoStreamIdx, audioStreamIdx,
                                                     &probeInfo)) {
            closeMediaOnWorker();
            emitError("无法解析视频尺寸或参数");
            return false;
        }

        workerHdrMeta = {};
        video_internal::extractStreamHdrMetadata(fmtCtx->streams[videoStreamIdx], nullptr,
                                                 &workerHdrMeta);
        hasFrameHdrMeta = false;
        {
            std::lock_guard<std::mutex> lk(frameMu);
            hdrMeta = workerHdrMeta;
        }

        if (!openVideoDecoderOnWorker(/*allowHw=*/true)) {
            if (!openVideoDecoderOnWorker(/*allowHw=*/false)) {
                closeMediaOnWorker();
                emitError(std::string("未找到视频解码器：") + probeInfo.video_codec);
                return false;
            }
        }

        // 打开音频解码器与 WASAPI 输出（无声卡环境自动降级静默时钟，不影响播放）
        if (audioStreamIdx >= 0) {
            const AVStream* ast = fmtCtx->streams[audioStreamIdx];
            const AVCodec* adec = avcodec_find_decoder(ast->codecpar->codec_id);
            if (adec != nullptr) {
                audioDecCtx = avcodec_alloc_context3(adec);
                if (audioDecCtx != nullptr &&
                    avcodec_parameters_to_context(audioDecCtx, ast->codecpar) >= 0 &&
                    avcodec_open2(audioDecCtx, adec, nullptr) >= 0) {
                    if (audioOut.open(48000, 2)) {
                        audioOut.setVolume(volume);
                        audioOut.setMuted(muted);
                        audioOut.setSpeed(speed);

                        AVChannelLayout outLayout{};
                        av_channel_layout_default(&outLayout, audioOut.channels());
                        AVChannelLayout inLayout = audioDecCtx->ch_layout;
                        if (inLayout.nb_channels <= 0) {
                            av_channel_layout_default(&inLayout, 2);
                        }
                        if (swr_alloc_set_opts2(&swrCtx, &outLayout, AV_SAMPLE_FMT_FLT,
                                                audioOut.sampleRate(), &inLayout,
                                                audioDecCtx->sample_fmt,
                                                audioDecCtx->sample_rate > 0
                                                    ? audioDecCtx->sample_rate
                                                    : 48000,
                                                0, nullptr) < 0 ||
                            swr_init(swrCtx) < 0) {
                            swr_free(&swrCtx);
                            audioOut.close();
                        }
                        av_channel_layout_uninit(&outLayout);
                    }
                } else {
                    avcodec_free_context(&audioDecCtx);
                }
            }
        }

        isOpen = true;
        fps = rationalToFps(probeInfo.fps_num, probeInfo.fps_den);
        defaultFrameDurMs = std::max<int64_t>(4, static_cast<int64_t>(std::llround(1000.0 / fps)));

        // 解码并呈现首帧（若硬解首帧异常则自动无缝回退软解）
        auto firstFrame = decodeNextVideoFrame(/*decodeAudio=*/autoPlay);
        if (!firstFrame && hwDevCtx != nullptr) {
            av_seek_frame(fmtCtx, videoStreamIdx, 0, AVSEEK_FLAG_BACKWARD);
            if (openVideoDecoderOnWorker(/*allowHw=*/false)) {
                demuxEof = false;
                firstFrame = decodeNextVideoFrame(/*decodeAudio=*/autoPlay);
            }
        }
        if (!firstFrame) {
            closeMediaOnWorker();
            emitError("视频首帧解码失败");
            return false;
        }

        pushToHistory(firstFrame);
        historyCursor = history.size() - 1;
        publishFrame(firstFrame);
        anchorClock(firstFrame->ptsMs);

        isPlaying = autoPlay;
        isEof = false;
        if (audioOut.isOpen()) {
            audioOut.setPlaying(isPlaying);
        }
        emitState();
        return true;
    }

    std::shared_ptr<DecodedVideoFrame> convertAvFrame(AVFrame* srcFrame) {
        if (srcFrame == nullptr || srcFrame->width <= 0 || srcFrame->height <= 0) return nullptr;

        AVFrame* workFrame = srcFrame;
        AVFrame* swTransfer = nullptr;
        if (hwPixFmt != AV_PIX_FMT_NONE && srcFrame->format == hwPixFmt) {
            swTransfer = av_frame_alloc();
            if (swTransfer == nullptr) return nullptr;
            if (av_hwframe_transfer_data(swTransfer, srcFrame, 0) < 0) {
                av_frame_free(&swTransfer);
                return nullptr;
            }
            if (av_frame_copy_props(swTransfer, srcFrame) < 0) {
                swTransfer->pts = srcFrame->pts;
                swTransfer->best_effort_timestamp = srcFrame->best_effort_timestamp;
                swTransfer->duration = srcFrame->duration;
                swTransfer->colorspace = srcFrame->colorspace;
                swTransfer->color_range = srcFrame->color_range;
                swTransfer->color_trc = srcFrame->color_trc;
                swTransfer->color_primaries = srcFrame->color_primaries;
            }
            workFrame = swTransfer;
        }

        const auto srcFmt = static_cast<AVPixelFormat>(workFrame->format);
        const AVPixelFormat normSrcFmt = video_internal::normalizeDeprecatedYuvj(srcFmt);
        const int w = workFrame->width;
        const int h = workFrame->height;
        const bool hasAlpha = (probeInfo.has_alpha != 0) || video_internal::pixFmtHasAlpha(srcFmt);
        const bool isRgbFmt = video_internal::pixFmtIsRgb(srcFmt);

        const AVStream* vst = fmtCtx->streams[videoStreamIdx];
        const AVCodecParameters* vpar = vst->codecpar;

        // 从首帧与携带 SEI 侧数据的帧补充更新 HDR 静态元数据（保留关键帧 MaxCLL / Mastering Display）
        if (!hasFrameHdrMeta || workFrame->nb_side_data > 0) {
            MiaoVideoHdrMetadata frameHdr{};
            video_internal::extractStreamHdrMetadata(vst, workFrame, &frameHdr);

            MiaoVideoHdrMetadata merged = workerHdrMeta;
            merged.hdr_transfer = frameHdr.hdr_transfer;
            merged.color_primaries = frameHdr.color_primaries;
            merged.is_hdr = frameHdr.is_hdr;
            merged.bit_depth = frameHdr.bit_depth;
            if (frameHdr.max_cll_nits > 0.0f) {
                merged.max_cll_nits = frameHdr.max_cll_nits;
            }
            if (frameHdr.max_fall_nits > 0.0f) {
                merged.max_fall_nits = frameHdr.max_fall_nits;
            }
            if (frameHdr.mastering_max_nits > 0.0f) {
                merged.mastering_max_nits = frameHdr.mastering_max_nits;
                merged.mastering_min_nits = frameHdr.mastering_min_nits;
            }
            merged.effective_max_nits = video_internal::computeEffectiveMaxNits(
                merged.is_hdr, merged.max_cll_nits, merged.mastering_max_nits);

            const bool changed =
                !hasFrameHdrMeta || std::memcmp(&merged, &workerHdrMeta, sizeof(merged)) != 0;
            hasFrameHdrMeta = true;
            if (changed) {
                workerHdrMeta = merged;
                std::lock_guard<std::mutex> lk(frameMu);
                hdrMeta = merged;
            }
        }

        auto out = std::make_shared<DecodedVideoFrame>();
        out->width = static_cast<uint32_t>(w);
        out->height = static_cast<uint32_t>(h);
        out->displayRotationDeg = probeInfo.rotation_deg;
        out->colorMatrix = video_internal::resolveColorMatrix(
            workFrame->colorspace, vpar ? vpar->color_space : AVCOL_SPC_UNSPECIFIED, w, h);
        out->colorFullRange = video_internal::resolveColorFullRange(
            srcFmt, workFrame->color_range, vpar ? vpar->color_range : AVCOL_RANGE_UNSPECIFIED);
        out->hdrTransfer = video_internal::resolveHdrTransfer(
            workFrame->color_trc, vpar ? vpar->color_trc : AVCOL_TRC_UNSPECIFIED);
        out->colorPrimaries = video_internal::resolveColorPrimaries(
            workFrame->color_primaries, vpar ? vpar->color_primaries : AVCOL_PRI_UNSPECIFIED);

        int64_t rawTs = workFrame->best_effort_timestamp;
        if (rawTs == AV_NOPTS_VALUE) rawTs = workFrame->pts;
        out->ptsMs = std::max<int64_t>(0, ptsToMs(rawTs, vst->time_base));
        if (workFrame->duration > 0) {
            out->durationMs =
                std::max<int64_t>(4, ptsToMs(workFrame->duration, vst->time_base));
        } else {
            out->durationMs = defaultFrameDurMs;
        }
        out->frameIndex = std::max<int64_t>(
            0, static_cast<int64_t>(std::llround((static_cast<double>(out->ptsMs) / 1000.0) * fps)));

        // 偶数维度 YUV：>8-bit 或 HDR 走 P010 零降级双平面直出，8-bit SDR 走 NV12 双平面直渲；
        // RGB / 透明通道 / 奇数尺寸走 RGBA8 预乘。
        const bool useDualPlaneYuv =
            !hasAlpha && !isRgbFmt && (w >= 2) && (h >= 2) && ((w & 1) == 0) && ((h & 1) == 0);
        if (useDualPlaneYuv) {
            const bool wantP010 = (video_internal::pixFmtBitDepth(normSrcFmt) > 8u) ||
                                  (out->hdrTransfer != video_internal::kVideoTransferSdr);
            if (wantP010) {
                out->format = VideoFrameFormat::P010;
                const uint32_t yStride = static_cast<uint32_t>(w) * 2u;
                const uint32_t uvStride = static_cast<uint32_t>(w) * 2u;
                const uint32_t uvH = static_cast<uint32_t>(h / 2);
                out->stride0 = yStride;
                out->stride1 = uvStride;
                out->plane0.resize(static_cast<size_t>(yStride) * static_cast<size_t>(h));
                out->plane1.resize(static_cast<size_t>(uvStride) * static_cast<size_t>(uvH));

                if (srcFmt == AV_PIX_FMT_P010LE) {
                    for (int row = 0; row < h; ++row) {
                        std::memcpy(
                            out->plane0.data() + static_cast<size_t>(row) * yStride,
                            workFrame->data[0] +
                                static_cast<ptrdiff_t>(row) * workFrame->linesize[0],
                            yStride);
                    }
                    for (uint32_t row = 0; row < uvH; ++row) {
                        std::memcpy(
                            out->plane1.data() + static_cast<size_t>(row) * uvStride,
                            workFrame->data[1] +
                                static_cast<ptrdiff_t>(row) * workFrame->linesize[1],
                            uvStride);
                    }
                } else {
                    ensureSws(w, h, normSrcFmt, AV_PIX_FMT_P010LE, out->colorMatrix,
                              out->colorFullRange);
                    if (swsCtx == nullptr) {
                        av_frame_free(&swTransfer);
                        return nullptr;
                    }
                    uint8_t* dstData[4] = {out->plane0.data(), out->plane1.data(), nullptr,
                                           nullptr};
                    int dstLinesize[4] = {static_cast<int>(yStride), static_cast<int>(uvStride), 0,
                                          0};
                    sws_scale(swsCtx, workFrame->data, workFrame->linesize, 0, h, dstData,
                              dstLinesize);
                }
            } else {
                out->format = VideoFrameFormat::Nv12;
                const uint32_t yStride = static_cast<uint32_t>(w);
                const uint32_t uvStride = static_cast<uint32_t>(w);
                const uint32_t uvH = static_cast<uint32_t>(h / 2);
                out->stride0 = yStride;
                out->stride1 = uvStride;
                out->plane0.resize(static_cast<size_t>(yStride) * static_cast<size_t>(h));
                out->plane1.resize(static_cast<size_t>(uvStride) * static_cast<size_t>(uvH));

                if (srcFmt == AV_PIX_FMT_NV12) {
                    for (int row = 0; row < h; ++row) {
                        std::memcpy(
                            out->plane0.data() + static_cast<size_t>(row) * yStride,
                            workFrame->data[0] +
                                static_cast<ptrdiff_t>(row) * workFrame->linesize[0],
                            yStride);
                    }
                    for (uint32_t row = 0; row < uvH; ++row) {
                        std::memcpy(
                            out->plane1.data() + static_cast<size_t>(row) * uvStride,
                            workFrame->data[1] +
                                static_cast<ptrdiff_t>(row) * workFrame->linesize[1],
                            uvStride);
                    }
                } else {
                    ensureSws(w, h, normSrcFmt, AV_PIX_FMT_NV12, out->colorMatrix,
                              out->colorFullRange);
                    if (swsCtx == nullptr) {
                        av_frame_free(&swTransfer);
                        return nullptr;
                    }
                    uint8_t* dstData[4] = {out->plane0.data(), out->plane1.data(), nullptr,
                                           nullptr};
                    int dstLinesize[4] = {static_cast<int>(yStride), static_cast<int>(uvStride), 0,
                                          0};
                    sws_scale(swsCtx, workFrame->data, workFrame->linesize, 0, h, dstData,
                              dstLinesize);
                }
            }
        } else {
            out->format = VideoFrameFormat::Rgba8Premul;
            const uint32_t rgbaStride = static_cast<uint32_t>(w) * 4u;
            out->stride0 = rgbaStride;
            out->plane0.resize(static_cast<size_t>(rgbaStride) * static_cast<size_t>(h));

            const float effectiveMaxNits =
                (workerHdrMeta.effective_max_nits >= 250.0f) ? workerHdrMeta.effective_max_nits
                                                             : 1000.0f;
            bool toneMappedHighBit = false;
            if (out->hdrTransfer != video_internal::kVideoTransferSdr &&
                video_internal::pixFmtBitDepth(normSrcFmt) > 8u) {
                ensureSws(w, h, normSrcFmt, AV_PIX_FMT_RGBA64LE, out->colorMatrix,
                          out->colorFullRange);
                if (swsCtx != nullptr) {
                    std::vector<uint16_t> rgba64(static_cast<size_t>(w) * static_cast<size_t>(h) *
                                                 4u);
                    uint8_t* dstData[4] = {reinterpret_cast<uint8_t*>(rgba64.data()), nullptr,
                                           nullptr, nullptr};
                    int dstLinesize[4] = {static_cast<int>(w * 8), 0, 0, 0};
                    sws_scale(swsCtx, workFrame->data, workFrame->linesize, 0, h, dstData,
                              dstLinesize);
                    video_internal::toneMapRgba64ToRgba8(rgba64.data(), out->width, out->height,
                                                         out->hdrTransfer, out->colorPrimaries,
                                                         effectiveMaxNits, out->plane0);
                    toneMappedHighBit = true;
                }
            }
            if (!toneMappedHighBit) {
                ensureSws(w, h, normSrcFmt, AV_PIX_FMT_RGBA, out->colorMatrix, out->colorFullRange);
                if (swsCtx == nullptr) {
                    av_frame_free(&swTransfer);
                    return nullptr;
                }
                uint8_t* dstData[4] = {out->plane0.data(), nullptr, nullptr, nullptr};
                int dstLinesize[4] = {static_cast<int>(rgbaStride), 0, 0, 0};
                sws_scale(swsCtx, workFrame->data, workFrame->linesize, 0, h, dstData, dstLinesize);
                video_internal::applyHdrToneMapRgba8InPlace(out->plane0, out->hdrTransfer,
                                                            out->colorPrimaries, effectiveMaxNits);
            }
            out->hdrTransfer = video_internal::kVideoTransferSdr;
            out->colorPrimaries = video_internal::kVideoPrimariesBt709;
            if (hasAlpha) {
                premultiplyRgba8InPlace(out->plane0);
            }
        }

        av_frame_free(&swTransfer);
        return out;
    }

    void ensureSws(int w, int h, AVPixelFormat srcFmt, AVPixelFormat dstFmt, uint8_t colorMatrix,
                   bool fullRange) {
        if (swsCtx != nullptr && swsSrcW == w && swsSrcH == h && swsSrcFmt == srcFmt &&
            swsDstFmt == dstFmt && swsColorMatrix == colorMatrix && swsFullRange == fullRange) {
            return;
        }
        if (swsCtx != nullptr) {
            sws_freeContext(swsCtx);
            swsCtx = nullptr;
        }
        swsCtx = sws_getContext(w, h, srcFmt, w, h, dstFmt, SWS_BILINEAR, nullptr, nullptr,
                                nullptr);
        if (swsCtx != nullptr) {
            const int swsCs = video_internal::swsCsFromColorMatrix(colorMatrix);
            const int srcRange = fullRange ? 1 : 0;
            if (dstFmt == AV_PIX_FMT_RGBA || dstFmt == AV_PIX_FMT_RGBA64LE) {
                sws_setColorspaceDetails(swsCtx, sws_getCoefficients(swsCs), srcRange,
                                         sws_getCoefficients(SWS_CS_ITU709), 1, 0, 1 << 16,
                                         1 << 16);
            } else if (dstFmt == AV_PIX_FMT_NV12 || dstFmt == AV_PIX_FMT_P010LE) {
                // 保持源 YUV 的色彩矩阵与量化范围一致，避免 YUVJ* 或 10-bit HDR 被静默压缩到 limited range
                sws_setColorspaceDetails(swsCtx, sws_getCoefficients(swsCs), srcRange,
                                         sws_getCoefficients(swsCs), srcRange, 0, 1 << 16, 1 << 16);
            }
        }
        swsSrcW = w;
        swsSrcH = h;
        swsSrcFmt = srcFmt;
        swsDstFmt = dstFmt;
        swsColorMatrix = colorMatrix;
        swsFullRange = fullRange;
    }

    void feedAudioPacket(AVPacket* pkt) {
        if (audioDecCtx == nullptr || swrCtx == nullptr || !audioOut.isOpen()) return;
        if (avcodec_send_packet(audioDecCtx, pkt) < 0) return;

        AVFrame* af = av_frame_alloc();
        if (af == nullptr) return;
        const AVStream* ast = fmtCtx->streams[audioStreamIdx];
        while (avcodec_receive_frame(audioDecCtx, af) == 0) {
            const int64_t ptsMs = std::max<int64_t>(
                0, ptsToMs(af->best_effort_timestamp != AV_NOPTS_VALUE ? af->best_effort_timestamp
                                                                       : af->pts,
                           ast->time_base));
            const int dstSamplesEst = static_cast<int>(av_rescale_rnd(
                swr_get_delay(swrCtx, audioDecCtx->sample_rate > 0 ? audioDecCtx->sample_rate : 48000) +
                    af->nb_samples,
                audioOut.sampleRate(),
                audioDecCtx->sample_rate > 0 ? audioDecCtx->sample_rate : 48000, AV_ROUND_UP));
            if (dstSamplesEst <= 0) continue;

            std::vector<float> outPcm(static_cast<size_t>(dstSamplesEst) *
                                      static_cast<size_t>(audioOut.channels()));
            uint8_t* outPtrs[1] = {reinterpret_cast<uint8_t*>(outPcm.data())};
            const int converted = swr_convert(swrCtx, outPtrs, dstSamplesEst,
                                              const_cast<const uint8_t**>(af->extended_data),
                                              af->nb_samples);
            if (converted > 0) {
                outPcm.resize(static_cast<size_t>(converted) *
                              static_cast<size_t>(audioOut.channels()));
                audioOut.pushPcm(ptsMs, std::move(outPcm));
            }
        }
        av_frame_free(&af);
    }

    std::shared_ptr<DecodedVideoFrame> decodeNextVideoFrame(bool decodeAudio) {
        if (!isOpen || fmtCtx == nullptr || videoDecCtx == nullptr) return nullptr;

        AVFrame* frame = av_frame_alloc();
        AVPacket* pkt = av_packet_alloc();
        if (frame == nullptr || pkt == nullptr) {
            av_frame_free(&frame);
            av_packet_free(&pkt);
            return nullptr;
        }

        std::shared_ptr<DecodedVideoFrame> result;

        while (true) {
            const int rr = avcodec_receive_frame(videoDecCtx, frame);
            if (rr == 0) {
                result = convertAvFrame(frame);
                break;
            }
            if (rr == AVERROR_EOF) {
                break;
            }
            if (rr != AVERROR(EAGAIN)) {
                break;
            }
            if (demuxEof) {
                break;
            }

            const int rd = av_read_frame(fmtCtx, pkt);
            if (rd < 0) {
                demuxEof = true;
                avcodec_send_packet(videoDecCtx, nullptr);
                continue;
            }
            if (pkt->stream_index == videoStreamIdx) {
                avcodec_send_packet(videoDecCtx, pkt);
            } else if (decodeAudio && pkt->stream_index == audioStreamIdx) {
                feedAudioPacket(pkt);
            }
            av_packet_unref(pkt);
        }

        av_packet_free(&pkt);
        av_frame_free(&frame);
        return result;
    }

    void pushToHistory(const std::shared_ptr<const DecodedVideoFrame>& f) {
        if (!f) return;
        history.push_back(f);
        historyBytes += f->memoryBytes();
        while (history.size() > 1 &&
               (history.size() > kMaxHistoryFrames || historyBytes > kMaxHistoryBytes)) {
            historyBytes -= history.front()->memoryBytes();
            history.pop_front();
            if (historyCursor > 0) --historyCursor;
        }
    }

    void clearHistory() {
        history.clear();
        historyBytes = 0;
        historyCursor = 0;
    }

    void flushDecodersForSeek() {
        if (videoDecCtx != nullptr) avcodec_flush_buffers(videoDecCtx);
        if (audioDecCtx != nullptr) avcodec_flush_buffers(audioDecCtx);
        if (audioOut.isOpen()) audioOut.flush();
        lookahead.clear();
        demuxEof = false;
        decoderDesynced = false;
    }

    void performFastPreviewSeek(int64_t targetMs) {
        if (!isOpen) return;
        const int64_t clamped =
            (probeInfo.duration_ms > 0) ? std::clamp<int64_t>(targetMs, 0, probeInfo.duration_ms)
                                        : std::max<int64_t>(0, targetMs);
        const AVStream* vst = fmtCtx->streams[videoStreamIdx];
        av_seek_frame(fmtCtx, videoStreamIdx, msToPts(clamped, vst->time_base),
                      AVSEEK_FLAG_BACKWARD);
        flushDecodersForSeek();

        auto frame = decodeNextVideoFrame(/*decodeAudio=*/false);
        if (frame) {
            clearHistory();
            pushToHistory(frame);
            historyCursor = 0;
            publishFrame(frame);
            anchorClock(frame->ptsMs);
            isEof = false;
            emitState();
        }
    }

    void performAccurateSeek(int64_t targetMs, bool preservePlayState) {
        if (!isOpen) return;
        const int64_t clamped =
            (probeInfo.duration_ms > 0) ? std::clamp<int64_t>(targetMs, 0, probeInfo.duration_ms)
                                        : std::max<int64_t>(0, targetMs);
        const AVStream* vst = fmtCtx->streams[videoStreamIdx];
        av_seek_frame(fmtCtx, videoStreamIdx, msToPts(clamped, vst->time_base),
                      AVSEEK_FLAG_BACKWARD);
        flushDecodersForSeek();

        clearHistory();
        std::shared_ptr<const DecodedVideoFrame> best;
        int decodedCount = 0;
        constexpr int kMaxSeekForwardFrames = 600;

        while (decodedCount < kMaxSeekForwardFrames) {
            auto f = decodeNextVideoFrame(/*decodeAudio=*/false);
            if (!f) break;
            ++decodedCount;
            pushToHistory(f);
            best = f;
            if (f->ptsMs + (defaultFrameDurMs / 2) >= clamped) {
                break;
            }
        }

        if (!best) {
            // 越过尾帧时回退到开头附近或保持最后帧
            if (!history.empty()) best = history.back();
        }

        if (best) {
            historyCursor = history.size() - 1;
            publishFrame(best);
            anchorClock(best->ptsMs);
            isEof = false;
        }
        if (!preservePlayState) {
            isPlaying = false;
        }
        if (audioOut.isOpen()) {
            audioOut.setPlaying(isPlaying);
        }
        emitState();
    }

    void performStepForward() {
        if (!isOpen) return;
        isPlaying = false;
        if (audioOut.isOpen()) {
            audioOut.setPlaying(false);
            audioOut.flush();
        }

        if (!history.empty() && historyCursor + 1 < history.size()) {
            ++historyCursor;
            auto f = history[historyCursor];
            publishFrame(f);
            anchorClock(f->ptsMs);
            decoderDesynced = (historyCursor + 1 < history.size());
            isEof = false;
            emitState();
            return;
        }

        if (decoderDesynced && !history.empty()) {
            performAccurateSeek(history[historyCursor]->ptsMs, /*preservePlayState=*/false);
        }

        auto next = decodeNextVideoFrame(/*decodeAudio=*/false);
        if (next) {
            pushToHistory(next);
            historyCursor = history.size() - 1;
            publishFrame(next);
            anchorClock(next->ptsMs);
            isEof = false;
        } else {
            isEof = true;
        }
        emitState();
    }

    void performStepBackward() {
        if (!isOpen || history.empty()) return;
        isPlaying = false;
        if (audioOut.isOpen()) {
            audioOut.setPlaying(false);
            audioOut.flush();
        }

        // 1. 环形缓存命中：0ms 瞬时回退上一帧
        if (historyCursor > 0) {
            --historyCursor;
            auto f = history[historyCursor];
            publishFrame(f);
            anchorClock(f->ptsMs);
            decoderDesynced = true;
            isEof = false;
            emitState();
            return;
        }

        // 2. 越过环形缓存起点：向前回退至前一个关键帧，重解码该 GOP 填满新缓存并精准停在当前帧前一帧
        auto curFrame = history.front();
        const int64_t targetExclusivePts = curFrame->ptsMs;
        if (targetExclusivePts <= 0) {
            emitState();
            return;
        }

        const AVStream* vst = fmtCtx->streams[videoStreamIdx];
        const int64_t backWindows[] = {1500, 4000, 10000, 25000, targetExclusivePts};
        std::deque<std::shared_ptr<const DecodedVideoFrame>> prevWindow;
        size_t prevBytes = 0;

        for (int64_t winMs : backWindows) {
            const int64_t seekMs = std::max<int64_t>(0, targetExclusivePts - winMs);
            av_seek_frame(fmtCtx, videoStreamIdx, msToPts(seekMs, vst->time_base),
                          AVSEEK_FLAG_BACKWARD);
            flushDecodersForSeek();

            prevWindow.clear();
            prevBytes = 0;
            int guard = 0;
            constexpr int kMaxBacktrackFrames = 900;

            while (guard < kMaxBacktrackFrames) {
                auto f = decodeNextVideoFrame(/*decodeAudio=*/false);
                if (!f) break;
                ++guard;
                if (f->ptsMs >= targetExclusivePts - 1) {
                    break;
                }
                prevWindow.push_back(f);
                prevBytes += f->memoryBytes();
                while (prevWindow.size() > 1 &&
                       (prevWindow.size() > kMaxHistoryFrames - 1 ||
                        prevBytes > kMaxHistoryBytes)) {
                    prevBytes -= prevWindow.front()->memoryBytes();
                    prevWindow.pop_front();
                }
            }

            if (!prevWindow.empty() || seekMs == 0) {
                break;
            }
        }

        if (!prevWindow.empty()) {
            // 将原当前帧附在末尾，确保紧接着按「+1 帧」同样 0ms 瞬回
            prevWindow.push_back(curFrame);
            prevBytes += curFrame->memoryBytes();
            history = std::move(prevWindow);
            historyBytes = prevBytes;
            historyCursor = history.size() - 2;
            auto prev = history[historyCursor];
            publishFrame(prev);
            anchorClock(prev->ptsMs);
            decoderDesynced = true;
            isEof = false;
        }
        emitState();
    }

    void anchorClock(int64_t mediaMs) {
        clockAnchorPtsMs = mediaMs;
        clockAnchorWall = SteadyClock::now();
    }

    int64_t currentMasterClockMs() const {
        if (audioOut.isOpen()) {
            int64_t audioMs = 0;
            if (audioOut.clockMs(audioMs)) {
                return audioMs;
            }
        }
        const auto elapsedUs = std::chrono::duration_cast<std::chrono::microseconds>(
                                   SteadyClock::now() - clockAnchorWall)
                                   .count();
        return clockAnchorPtsMs +
               static_cast<int64_t>(std::llround((static_cast<double>(elapsedUs) / 1000.0) * speed));
    }

    void publishFrame(const std::shared_ptr<const DecodedVideoFrame>& f) {
        if (!f) return;
        {
            std::lock_guard<std::mutex> lk(frameMu);
            publishedFrame = f;
        }
        if (callbacks.onFrameReady) {
            callbacks.onFrameReady(f);
        }
    }

    void emitState() {
        if (!callbacks.onStateChanged) return;
        VideoPlaybackSnapshot snap;
        snap.open = isOpen;
        snap.playing = isPlaying;
        snap.eof = isEof;
        snap.scrubbing = isScrubbing;
        snap.muted = muted;
        snap.volume = volume;
        snap.speed = speed;
        snap.loop = loop;
        snap.durationMs = probeInfo.duration_ms;
        snap.frameCount = probeInfo.frame_count;
        snap.fps = fps;
        snap.info = probeInfo;
        if (!history.empty() && historyCursor < history.size()) {
            snap.positionMs = history[historyCursor]->ptsMs;
            snap.currentFrame = history[historyCursor]->frameIndex;
        }
        callbacks.onStateChanged(snap);
    }

    void emitError(const std::string& msg) {
        if (callbacks.onError) callbacks.onError(msg);
        if (callbacks.onStateChanged) {
            VideoPlaybackSnapshot snap;
            snap.open = false;
            snap.errorMessage = msg;
            callbacks.onStateChanged(snap);
        }
    }

    void handleCommands() {
        std::deque<EngineCmd> localCmds;
        bool runScrub = false;
        int64_t scrubTarget = 0;

        {
            std::lock_guard<std::mutex> lk(cmdMu);
            localCmds.swap(cmdQueue);
            if (hasPendingScrub) {
                runScrub = true;
                scrubTarget = pendingScrubMs;
                hasPendingScrub = false;
            }
        }

        for (auto& cmd : localCmds) {
            switch (cmd.type) {
                case CmdType::Open:
                    openMediaOnWorker(cmd.path, cmd.flag);
                    break;
                case CmdType::Close:
                    closeMediaOnWorker();
                    emitState();
                    break;
                case CmdType::Play:
                    if (isOpen) {
                        if (isEof) {
                            performAccurateSeek(0, /*preservePlayState=*/true);
                        } else if (decoderDesynced && !history.empty()) {
                            performAccurateSeek(history[historyCursor]->ptsMs,
                                                /*preservePlayState=*/true);
                        }
                        isPlaying = true;
                        isEof = false;
                        if (!history.empty()) anchorClock(history[historyCursor]->ptsMs);
                        if (audioOut.isOpen()) audioOut.setPlaying(true);
                        emitState();
                    }
                    break;
                case CmdType::Pause:
                    if (isOpen) {
                        isPlaying = false;
                        if (audioOut.isOpen()) audioOut.setPlaying(false);
                        emitState();
                    }
                    break;
                case CmdType::TogglePlay:
                    if (isOpen) {
                        if (isPlaying) {
                            isPlaying = false;
                            if (audioOut.isOpen()) audioOut.setPlaying(false);
                            emitState();
                        } else {
                            if (isEof) {
                                performAccurateSeek(0, /*preservePlayState=*/true);
                            } else if (decoderDesynced && !history.empty()) {
                                performAccurateSeek(history[historyCursor]->ptsMs,
                                                    /*preservePlayState=*/true);
                            }
                            isPlaying = true;
                            isEof = false;
                            if (!history.empty()) anchorClock(history[historyCursor]->ptsMs);
                            if (audioOut.isOpen()) audioOut.setPlaying(true);
                            emitState();
                        }
                    }
                    break;
                case CmdType::BeginScrub:
                    if (isOpen) {
                        resumeAfterScrub = isPlaying;
                        isScrubbing = true;
                        isPlaying = false;
                        if (audioOut.isOpen()) {
                            audioOut.setPlaying(false);
                            audioOut.flush();
                        }
                        emitState();
                    }
                    break;
                case CmdType::EndScrub:
                    if (isOpen) {
                        isScrubbing = false;
                        const bool resume = resumeAfterScrub;
                        resumeAfterScrub = false;
                        performAccurateSeek(cmd.targetMs, /*preservePlayState=*/false);
                        if (resume) {
                            isPlaying = true;
                            if (!history.empty()) anchorClock(history[historyCursor]->ptsMs);
                            if (audioOut.isOpen()) audioOut.setPlaying(true);
                            emitState();
                        }
                    }
                    break;
                case CmdType::SeekAccurate:
                    if (isOpen) {
                        const bool wasPlaying = isPlaying;
                        performAccurateSeek(cmd.targetMs, /*preservePlayState=*/false);
                        if (wasPlaying) {
                            isPlaying = true;
                            if (!history.empty()) anchorClock(history[historyCursor]->ptsMs);
                            if (audioOut.isOpen()) audioOut.setPlaying(true);
                            emitState();
                        }
                    }
                    break;
                case CmdType::StepForward:
                    performStepForward();
                    break;
                case CmdType::StepBackward:
                    performStepBackward();
                    break;
            }
        }

        if (runScrub && isOpen && isScrubbing) {
            performFastPreviewSeek(scrubTarget);
        }
    }

    void runLoop() {
        auto lastStateEmit = SteadyClock::now();

        while (true) {
            handleCommands();

            // 无论播放还是暂停，始终即时响应倍速/音量/静音/循环变更并回传状态
            bool paramChanged = false;
            const double reqSpeed = desiredSpeed.load(std::memory_order_acquire);
            if (std::abs(reqSpeed - speed) > 0.001) {
                if (isOpen && isPlaying) anchorClock(currentMasterClockMs());
                speed = reqSpeed;
                if (audioOut.isOpen()) audioOut.setSpeed(speed);
                paramChanged = true;
            }
            const double reqVol = desiredVolume.load(std::memory_order_acquire);
            if (std::abs(reqVol - volume) > 0.001) {
                volume = reqVol;
                if (audioOut.isOpen()) audioOut.setVolume(volume);
                paramChanged = true;
            }
            const bool reqMute = desiredMuted.load(std::memory_order_acquire);
            if (reqMute != muted) {
                muted = reqMute;
                if (audioOut.isOpen()) audioOut.setMuted(muted);
                paramChanged = true;
            }
            const bool reqLoop = desiredLoop.load(std::memory_order_acquire);
            if (reqLoop != loop) {
                loop = reqLoop;
                paramChanged = true;
            }
            if (paramChanged) {
                emitState();
            }

            {
                std::unique_lock<std::mutex> lk(cmdMu);
                if (shuttingDown) break;
                if (!isOpen || !isPlaying || isScrubbing) {
                    if (cmdQueue.empty() && !hasPendingScrub) {
                        cmdCv.wait(lk);
                    }
                    continue;
                }
            }

            // 预解码少量视频帧 + 喂入音频流保持低延迟平滑
            while (lookahead.size() < 4 && !demuxEof) {
                if (audioOut.isOpen() && audioOut.queuedInputMs() > kMaxAudioBufferAheadMs &&
                    !lookahead.empty()) {
                    break;
                }
                auto f = decodeNextVideoFrame(/*decodeAudio=*/true);
                if (!f) break;
                lookahead.push_back(std::move(f));
            }

            if (lookahead.empty()) {
                if (loop) {
                    performAccurateSeek(0, /*preservePlayState=*/false);
                    isPlaying = true;
                    if (!history.empty()) anchorClock(history[historyCursor]->ptsMs);
                    if (audioOut.isOpen()) audioOut.setPlaying(true);
                    emitState();
                } else {
                    isPlaying = false;
                    isEof = true;
                    if (audioOut.isOpen()) audioOut.setPlaying(false);
                    emitState();
                }
                continue;
            }

            const int64_t masterMs = currentMasterClockMs();
            auto nextFrame = lookahead.front();
            const int64_t deltaMs = nextFrame->ptsMs - masterMs;

            if (deltaMs > 3) {
                // 等待至呈现时刻（可被外部命令即时唤醒）
                const int64_t waitWallMs = std::clamp<int64_t>(
                    static_cast<int64_t>(std::llround(static_cast<double>(deltaMs) / speed)), 1,
                    20);
                std::unique_lock<std::mutex> lk(cmdMu);
                if (!shuttingDown && cmdQueue.empty() && !hasPendingScrub) {
                    cmdCv.wait_for(lk, std::chrono::milliseconds(waitWallMs));
                }
                continue;
            }

            // 若严重落后（例如 2x/3x 高码率 4K），适度跳过中间陈旧帧追赶时钟，仍写入历史供逐帧使用
            while (lookahead.size() > 1 && (lookahead[1]->ptsMs - masterMs) <= -40) {
                pushToHistory(lookahead.front());
                lookahead.pop_front();
            }

            auto showFrame = lookahead.front();
            lookahead.pop_front();
            pushToHistory(showFrame);
            historyCursor = history.size() - 1;
            publishFrame(showFrame);

            const auto now = SteadyClock::now();
            if (std::chrono::duration_cast<std::chrono::milliseconds>(now - lastStateEmit).count() >=
                40) {
                lastStateEmit = now;
                emitState();
            }
        }

        closeMediaOnWorker();
    }

    VideoEngineCallbacks callbacks;

    mutable std::mutex cmdMu;
    std::condition_variable cmdCv;
    std::deque<EngineCmd> cmdQueue;
    bool shuttingDown = false;
    bool hasPendingScrub = false;
    int64_t pendingScrubMs = 0;

    std::atomic<double> desiredSpeed{1.0};
    std::atomic<double> desiredVolume{1.0};
    std::atomic_bool desiredMuted{false};
    std::atomic_bool desiredLoop{false};

    mutable std::mutex frameMu;
    std::shared_ptr<const DecodedVideoFrame> publishedFrame;
    MiaoVideoHdrMetadata hdrMeta{};

    // worker 独享状态
    MiaoVideoHdrMetadata workerHdrMeta{};
    bool hasFrameHdrMeta = false;
    AVFormatContext* fmtCtx = nullptr;
    AVCodecContext* videoDecCtx = nullptr;
    AVCodecContext* audioDecCtx = nullptr;
    AVBufferRef* hwDevCtx = nullptr;
    AVPixelFormat hwPixFmt = AV_PIX_FMT_NONE;
    SwsContext* swsCtx = nullptr;
    int swsSrcW = 0;
    int swsSrcH = 0;
    AVPixelFormat swsSrcFmt = AV_PIX_FMT_NONE;
    AVPixelFormat swsDstFmt = AV_PIX_FMT_NONE;
    uint8_t swsColorMatrix = 0xFF;
    bool swsFullRange = false;
    SwrContext* swrCtx = nullptr;
    int videoStreamIdx = -1;
    int audioStreamIdx = -1;

    WasapiAudioOutput audioOut;
    MiaoVideoProbeInfo probeInfo{};
    double fps = 30.0;
    int64_t defaultFrameDurMs = 33;

    bool isOpen = false;
    bool isPlaying = false;
    bool isEof = false;
    bool isScrubbing = false;
    bool resumeAfterScrub = false;
    bool decoderDesynced = false;
    bool demuxEof = false;

    double speed = 1.0;
    double volume = 1.0;
    bool muted = false;
    bool loop = false;

    int64_t clockAnchorPtsMs = 0;
    SteadyClock::time_point clockAnchorWall = SteadyClock::now();

    std::deque<std::shared_ptr<const DecodedVideoFrame>> history;
    size_t historyBytes = 0;
    size_t historyCursor = 0;
    std::deque<std::shared_ptr<const DecodedVideoFrame>> lookahead;
    std::deque<AVPacket*> pendingAudioPkts;

    std::thread worker;
};

VideoDecoderEngine::VideoDecoderEngine(VideoEngineCallbacks callbacks)
    : m_impl(std::make_unique<Impl>(std::move(callbacks))) {}

VideoDecoderEngine::~VideoDecoderEngine() = default;

void VideoDecoderEngine::open(const std::string& pathUtf8, bool autoPlay) {
    m_impl->enqueue(EngineCmd{CmdType::Open, pathUtf8, 0, autoPlay});
}

void VideoDecoderEngine::close() {
    m_impl->enqueue(EngineCmd{CmdType::Close, {}, 0, false});
}

void VideoDecoderEngine::play() {
    m_impl->enqueue(EngineCmd{CmdType::Play, {}, 0, false});
}

void VideoDecoderEngine::pause() {
    m_impl->enqueue(EngineCmd{CmdType::Pause, {}, 0, false});
}

void VideoDecoderEngine::togglePlay() {
    m_impl->enqueue(EngineCmd{CmdType::TogglePlay, {}, 0, false});
}

void VideoDecoderEngine::setSpeed(double speed) {
    m_impl->desiredSpeed.store(std::clamp(speed, 0.25, 3.0), std::memory_order_release);
    m_impl->cmdCv.notify_one();
}

void VideoDecoderEngine::setVolume(double volume) {
    m_impl->desiredVolume.store(std::clamp(volume, 0.0, 1.0), std::memory_order_release);
    m_impl->cmdCv.notify_one();
}

void VideoDecoderEngine::setMuted(bool muted) {
    m_impl->desiredMuted.store(muted, std::memory_order_release);
    m_impl->cmdCv.notify_one();
}

void VideoDecoderEngine::setLoop(bool loop) {
    m_impl->desiredLoop.store(loop, std::memory_order_release);
    m_impl->cmdCv.notify_one();
}

void VideoDecoderEngine::beginScrub() {
    m_impl->enqueue(EngineCmd{CmdType::BeginScrub, {}, 0, false});
}

void VideoDecoderEngine::scrubToMs(int64_t targetMs) {
    m_impl->requestScrubPreview(targetMs);
}

void VideoDecoderEngine::endScrub(int64_t targetMs) {
    m_impl->enqueue(EngineCmd{CmdType::EndScrub, {}, std::max<int64_t>(0, targetMs), false});
}

void VideoDecoderEngine::seekAccurateMs(int64_t targetMs) {
    m_impl->enqueue(EngineCmd{CmdType::SeekAccurate, {}, std::max<int64_t>(0, targetMs), false});
}

void VideoDecoderEngine::stepForward() {
    m_impl->enqueue(EngineCmd{CmdType::StepForward, {}, 0, false});
}

void VideoDecoderEngine::stepBackward() {
    m_impl->enqueue(EngineCmd{CmdType::StepBackward, {}, 0, false});
}

std::shared_ptr<const DecodedVideoFrame> VideoDecoderEngine::currentFrame() const {
    return m_impl->getCurrentFrame();
}

MiaoVideoHdrMetadata VideoDecoderEngine::hdrMetadata() const {
    return m_impl->getHdrMetadata();
}

bool VideoDecoderEngine::convertFrameToRgba16f(const DecodedVideoFrame& frame, bool mirrorX,
                                               bool mirrorY, int userRotationDeg,
                                               std::vector<uint16_t>& outRgba16f, uint32_t& outW,
                                               uint32_t& outH, float* outPeakNits) {
    outRgba16f.clear();
    outW = 0;
    outH = 0;
    if (outPeakNits != nullptr) {
        *outPeakNits = video_internal::kSdrRefWhiteNits;
    }
    if (frame.width == 0 || frame.height == 0 || frame.plane0.empty()) return false;

    const uint32_t w = frame.width;
    const uint32_t h = frame.height;
    const uint16_t kHalfOne = video_internal::floatToHalf(1.0f);
    std::vector<uint16_t> rawRgba16f(static_cast<size_t>(w) * static_cast<size_t>(h) * 4u);
    float maxLinear = 0.0f;

    auto toLinearScrgb = [&](float& r, float& g, float& b) noexcept {
        if (frame.hdrTransfer == video_internal::kVideoTransferPq) {
            r = video_internal::pqToLinearSdrRef(r);
            g = video_internal::pqToLinearSdrRef(g);
            b = video_internal::pqToLinearSdrRef(b);
        } else if (frame.hdrTransfer == video_internal::kVideoTransferHlg) {
            video_internal::hlgToLinearSdrRef(r, g, b, frame.colorPrimaries);
        } else {
            r = video_internal::srgbToLinear(r);
            g = video_internal::srgbToLinear(g);
            b = video_internal::srgbToLinear(b);
        }
        video_internal::convertPrimariesToRec709(r, g, b, frame.colorPrimaries);
        r = std::isfinite(r) ? std::clamp(r, -16.0f, 65000.0f) : 0.0f;
        g = std::isfinite(g) ? std::clamp(g, -16.0f, 65000.0f) : 0.0f;
        b = std::isfinite(b) ? std::clamp(b, -16.0f, 65000.0f) : 0.0f;
        const float lum = 0.2126f * r + 0.7152f * g + 0.0722f * b;
        const float pixMax = std::max({lum, r, g, b});
        if (pixMax > maxLinear) {
            maxLinear = pixMax;
        }
    };

    if (frame.format == VideoFrameFormat::P010 || frame.format == VideoFrameFormat::Nv12) {
        if (frame.plane1.empty()) return false;
        const bool isP010 = (frame.format == VideoFrameFormat::P010);
        const uint32_t uvW = (w + 1u) / 2u;
        const uint32_t uvH = (h + 1u) / 2u;
        const uint32_t minStride0 = isP010 ? (w * 2u) : w;
        const uint32_t minStride1 = isP010 ? (uvW * 4u) : (uvW * 2u);
        const uint32_t stride0 = (frame.stride0 > 0u) ? frame.stride0 : minStride0;
        const uint32_t stride1 = (frame.stride1 > 0u) ? frame.stride1 : minStride1;
        if (stride0 < minStride0 || stride1 < minStride1) return false;
        if (frame.plane0.size() < static_cast<size_t>(stride0) * (h - 1u) + minStride0 ||
            frame.plane1.size() < static_cast<size_t>(stride1) * (uvH - 1u) + minStride1) {
            return false;
        }

        struct UvTapX {
            uint32_t x0;
            uint32_t x1;
            float wx0;
            float wx1;
        };
        std::vector<UvTapX> uvTapsX(w);
        const float maxUvX = static_cast<float>(uvW - 1u);
        for (uint32_t x = 0; x < w; ++x) {
            const float ux =
                std::clamp((static_cast<float>(x) + 0.5f) * 0.5f - 0.5f, 0.0f, maxUvX);
            const uint32_t x0 = static_cast<uint32_t>(ux);
            const uint32_t x1 = std::min(x0 + 1u, uvW - 1u);
            const float fx = ux - static_cast<float>(x0);
            uvTapsX[x] = UvTapX{x0, x1, 1.0f - fx, fx};
        }

        const uint8_t* yBase = frame.plane0.data();
        const uint8_t* uvBase = frame.plane1.data();
        const float maxUvY = static_cast<float>(uvH - 1u);
        uint16_t* dst = rawRgba16f.data();

        for (uint32_t y = 0; y < h; ++y) {
            const uint8_t* yRow = yBase + static_cast<size_t>(y) * stride0;
            const float uy =
                std::clamp((static_cast<float>(y) + 0.5f) * 0.5f - 0.5f, 0.0f, maxUvY);
            const uint32_t y0 = static_cast<uint32_t>(uy);
            const uint32_t y1 = std::min(y0 + 1u, uvH - 1u);
            const float fy = uy - static_cast<float>(y0);
            const float wy0 = 1.0f - fy;
            const float wy1 = fy;
            const uint8_t* uvRow0 = uvBase + static_cast<size_t>(y0) * stride1;
            const uint8_t* uvRow1 = uvBase + static_cast<size_t>(y1) * stride1;
            uint16_t* outRow = dst + static_cast<size_t>(y) * w * 4u;

            if (isP010) {
                for (uint32_t x = 0; x < w; ++x) {
                    const float y10 =
                        static_cast<float>(readU16Le(yRow + static_cast<size_t>(x) * 2u) >> 6);
                    const UvTapX& tx = uvTapsX[x];
                    const uint8_t* p00 = uvRow0 + static_cast<size_t>(tx.x0) * 4u;
                    const uint8_t* p10 = uvRow0 + static_cast<size_t>(tx.x1) * 4u;
                    const uint8_t* p01 = uvRow1 + static_cast<size_t>(tx.x0) * 4u;
                    const uint8_t* p11 = uvRow1 + static_cast<size_t>(tx.x1) * 4u;

                    const float uTop =
                        tx.wx0 * static_cast<float>(readU16Le(p00) >> 6) +
                        tx.wx1 * static_cast<float>(readU16Le(p10) >> 6);
                    const float uBot =
                        tx.wx0 * static_cast<float>(readU16Le(p01) >> 6) +
                        tx.wx1 * static_cast<float>(readU16Le(p11) >> 6);
                    const float vTop =
                        tx.wx0 * static_cast<float>(readU16Le(p00 + 2u) >> 6) +
                        tx.wx1 * static_cast<float>(readU16Le(p10 + 2u) >> 6);
                    const float vBot =
                        tx.wx0 * static_cast<float>(readU16Le(p01 + 2u) >> 6) +
                        tx.wx1 * static_cast<float>(readU16Le(p11 + 2u) >> 6);
                    const float u10 = wy0 * uTop + wy1 * uBot;
                    const float v10 = wy0 * vTop + wy1 * vBot;

                    float yf = 0.0f;
                    float cb = 0.0f;
                    float cr = 0.0f;
                    if (frame.colorFullRange) {
                        yf = y10 * (1.0f / 1023.0f);
                        cb = (u10 - 512.0f) * (1.0f / 1023.0f);
                        cr = (v10 - 512.0f) * (1.0f / 1023.0f);
                    } else {
                        yf = (y10 - 64.0f) * (1.0f / 876.0f);
                        cb = (u10 - 512.0f) * (1.0f / 896.0f);
                        cr = (v10 - 512.0f) * (1.0f / 896.0f);
                    }

                    float r = 0.0f;
                    float g = 0.0f;
                    float b = 0.0f;
                    video_internal::ycbcrToRgbNormalized(yf, cb, cr, frame.colorMatrix, r, g, b);
                    toLinearScrgb(r, g, b);

                    uint16_t* px = outRow + static_cast<size_t>(x) * 4u;
                    px[0] = video_internal::floatToHalf(r);
                    px[1] = video_internal::floatToHalf(g);
                    px[2] = video_internal::floatToHalf(b);
                    px[3] = kHalfOne;
                }
            } else {
                for (uint32_t x = 0; x < w; ++x) {
                    const float y8 = static_cast<float>(yRow[x]);
                    const UvTapX& tx = uvTapsX[x];
                    const uint8_t* p00 = uvRow0 + static_cast<size_t>(tx.x0) * 2u;
                    const uint8_t* p10 = uvRow0 + static_cast<size_t>(tx.x1) * 2u;
                    const uint8_t* p01 = uvRow1 + static_cast<size_t>(tx.x0) * 2u;
                    const uint8_t* p11 = uvRow1 + static_cast<size_t>(tx.x1) * 2u;

                    const float uTop = tx.wx0 * static_cast<float>(p00[0]) +
                                       tx.wx1 * static_cast<float>(p10[0]);
                    const float uBot = tx.wx0 * static_cast<float>(p01[0]) +
                                       tx.wx1 * static_cast<float>(p11[0]);
                    const float vTop = tx.wx0 * static_cast<float>(p00[1]) +
                                       tx.wx1 * static_cast<float>(p10[1]);
                    const float vBot = tx.wx0 * static_cast<float>(p01[1]) +
                                       tx.wx1 * static_cast<float>(p11[1]);
                    const float u8 = wy0 * uTop + wy1 * uBot;
                    const float v8 = wy0 * vTop + wy1 * vBot;

                    float yf = 0.0f;
                    float cb = 0.0f;
                    float cr = 0.0f;
                    if (frame.colorFullRange) {
                        yf = y8 * (1.0f / 255.0f);
                        cb = (u8 - 128.0f) * (1.0f / 255.0f);
                        cr = (v8 - 128.0f) * (1.0f / 255.0f);
                    } else {
                        yf = (y8 - 16.0f) * (1.0f / 219.0f);
                        cb = (u8 - 128.0f) * (1.0f / 224.0f);
                        cr = (v8 - 128.0f) * (1.0f / 224.0f);
                    }

                    float r = 0.0f;
                    float g = 0.0f;
                    float b = 0.0f;
                    video_internal::ycbcrToRgbNormalized(yf, cb, cr, frame.colorMatrix, r, g, b);
                    toLinearScrgb(r, g, b);

                    uint16_t* px = outRow + static_cast<size_t>(x) * 4u;
                    px[0] = video_internal::floatToHalf(r);
                    px[1] = video_internal::floatToHalf(g);
                    px[2] = video_internal::floatToHalf(b);
                    px[3] = kHalfOne;
                }
            }
        }
    } else {
        const uint32_t minStride0 = w * 4u;
        const uint32_t stride0 = (frame.stride0 > 0u) ? frame.stride0 : minStride0;
        if (stride0 < minStride0 ||
            frame.plane0.size() < static_cast<size_t>(stride0) * (h - 1u) + minStride0) {
            return false;
        }
        const uint8_t* srcBase = frame.plane0.data();
        uint16_t* dst = rawRgba16f.data();
        for (uint32_t y = 0; y < h; ++y) {
            const uint8_t* srcRow = srcBase + static_cast<size_t>(y) * stride0;
            uint16_t* outRow = dst + static_cast<size_t>(y) * w * 4u;
            for (uint32_t x = 0; x < w; ++x) {
                const uint8_t* s = srcRow + static_cast<size_t>(x) * 4u;
                const uint8_t pa = s[3];
                const float a = static_cast<float>(pa) * (1.0f / 255.0f);
                float r = 0.0f;
                float g = 0.0f;
                float b = 0.0f;
                if (pa == 255u) {
                    r = static_cast<float>(s[0]) * (1.0f / 255.0f);
                    g = static_cast<float>(s[1]) * (1.0f / 255.0f);
                    b = static_cast<float>(s[2]) * (1.0f / 255.0f);
                } else if (pa > 0u) {
                    const float invA = 1.0f / static_cast<float>(pa);
                    r = std::clamp(static_cast<float>(s[0]) * invA, 0.0f, 1.0f);
                    g = std::clamp(static_cast<float>(s[1]) * invA, 0.0f, 1.0f);
                    b = std::clamp(static_cast<float>(s[2]) * invA, 0.0f, 1.0f);
                }
                toLinearScrgb(r, g, b);

                uint16_t* px = outRow + static_cast<size_t>(x) * 4u;
                px[0] = video_internal::floatToHalf(r);
                px[1] = video_internal::floatToHalf(g);
                px[2] = video_internal::floatToHalf(b);
                px[3] = video_internal::floatToHalf(a);
            }
        }
    }

    if (outPeakNits != nullptr) {
        *outPeakNits = std::clamp(maxLinear * video_internal::kSdrRefWhiteNits,
                                  video_internal::kSdrRefWhiteNits, video_internal::kPqMaxNits);
    }

    // 与 convertFrameToRgba8 严格一致的几何变换顺序：先容器旋正，再镜像，最后用户旋转
    const int dispRot = ((frame.displayRotationDeg % 360) + 360) % 360;
    const int userRot = ((userRotationDeg % 360) + 360) % 360;
    if (dispRot == 0 && !mirrorX && !mirrorY && userRot == 0) {
        outW = w;
        outH = h;
        outRgba16f = std::move(rawRgba16f);
        return !outRgba16f.empty();
    }

    std::vector<uint16_t> upright;
    uint32_t uw = 0;
    uint32_t uh = 0;
    if (dispRot == 0) {
        upright = std::move(rawRgba16f);
        uw = w;
        uh = h;
    } else {
        rotateRgba16f(rawRgba16f.data(), w, h, dispRot, upright, uw, uh);
    }
    mirrorRgba16f(upright, uw, uh, mirrorX, mirrorY);
    if (userRot == 0) {
        outW = uw;
        outH = uh;
        outRgba16f = std::move(upright);
    } else {
        rotateRgba16f(upright.data(), uw, uh, userRot, outRgba16f, outW, outH);
    }
    return !outRgba16f.empty();
}

bool VideoDecoderEngine::convertFrameToRgba8(const DecodedVideoFrame& frame, bool mirrorX,
                                             bool mirrorY, int userRotationDeg,
                                             std::vector<uint8_t>& outRgba, uint32_t& outW,
                                             uint32_t& outH) {
    outRgba.clear();
    outW = 0;
    outH = 0;
    if (frame.width == 0 || frame.height == 0 || frame.plane0.empty()) return false;

    // HDR 帧走高精度线性 scRGB -> BT.2390 色调映射 -> sRGB 8-bit 管线，保留 10-bit PQ/HLG 高光与色阶精度
    if (frame.hdrTransfer != video_internal::kVideoTransferSdr) {
        std::vector<uint16_t> rgba16f;
        uint32_t w = 0;
        uint32_t h = 0;
        float peakNits = 1000.0f;
        if (!convertFrameToRgba16f(frame, mirrorX, mirrorY, userRotationDeg, rgba16f, w, h,
                                   &peakNits) ||
            rgba16f.empty() || w == 0 || h == 0) {
            return false;
        }
        const float btMaxNits =
            std::clamp(std::max(peakNits, 1000.0f), 250.0f, video_internal::kPqMaxNits);
        const video_internal::Bt2390Params btParams = video_internal::makeBt2390Params(btMaxNits);
        const size_t pixelCount = static_cast<size_t>(w) * static_cast<size_t>(h);
        outRgba.resize(pixelCount * 4u);
        uint8_t* dst = outRgba.data();
        const uint16_t* src = rgba16f.data();
        for (size_t i = 0; i < pixelCount; ++i) {
            const uint16_t* s = src + i * 4u;
            float r = video_internal::halfToFloat(s[0]);
            float g = video_internal::halfToFloat(s[1]);
            float b = video_internal::halfToFloat(s[2]);
            const float a = std::clamp(video_internal::halfToFloat(s[3]), 0.0f, 1.0f);
            video_internal::toneMapBt2390ToSdr709(r, g, b, btParams);
            dst[i * 4u + 0u] = static_cast<uint8_t>(std::lround(video_internal::linearToSrgb(r) * 255.0f));
            dst[i * 4u + 1u] = static_cast<uint8_t>(std::lround(video_internal::linearToSrgb(g) * 255.0f));
            dst[i * 4u + 2u] = static_cast<uint8_t>(std::lround(video_internal::linearToSrgb(b) * 255.0f));
            dst[i * 4u + 3u] = static_cast<uint8_t>(std::lround(a * 255.0f));
        }
        outW = w;
        outH = h;
        return !outRgba.empty();
    }

    std::vector<uint8_t> rawRgba;
    if (frame.format == VideoFrameFormat::Nv12 || frame.format == VideoFrameFormat::P010) {
        if (frame.plane1.empty()) return false;
        const bool isP010 = (frame.format == VideoFrameFormat::P010);
        const uint32_t uvW = (frame.width + 1u) / 2u;
        const uint32_t uvH = (frame.height + 1u) / 2u;
        const uint32_t minStride0 = isP010 ? (frame.width * 2u) : frame.width;
        const uint32_t minStride1 = isP010 ? (uvW * 4u) : (uvW * 2u);
        const uint32_t stride0 = (frame.stride0 > 0u) ? frame.stride0 : minStride0;
        const uint32_t stride1 = (frame.stride1 > 0u) ? frame.stride1 : minStride1;
        if (stride0 < minStride0 || stride1 < minStride1) return false;
        if (frame.plane0.size() < static_cast<size_t>(stride0) * (frame.height - 1u) + minStride0 ||
            frame.plane1.size() < static_cast<size_t>(stride1) * (uvH - 1u) + minStride1) {
            return false;
        }

        const AVPixelFormat srcPixFmt = isP010 ? AV_PIX_FMT_P010LE : AV_PIX_FMT_NV12;
        SwsContext* sws = sws_getContext(
            static_cast<int>(frame.width), static_cast<int>(frame.height), srcPixFmt,
            static_cast<int>(frame.width), static_cast<int>(frame.height), AV_PIX_FMT_RGBA,
            SWS_LANCZOS, nullptr, nullptr, nullptr);
        if (sws == nullptr) return false;
        const int cs = video_internal::swsCsFromColorMatrix(frame.colorMatrix);
        sws_setColorspaceDetails(sws, sws_getCoefficients(cs), frame.colorFullRange ? 1 : 0,
                                 sws_getCoefficients(SWS_CS_ITU709), 1, 0, 1 << 16, 1 << 16);

        rawRgba.resize(static_cast<size_t>(frame.width) * frame.height * 4u);
        const uint8_t* srcData[4] = {frame.plane0.data(), frame.plane1.data(), nullptr, nullptr};
        int srcLinesize[4] = {static_cast<int>(stride0), static_cast<int>(stride1), 0, 0};
        uint8_t* dstData[4] = {rawRgba.data(), nullptr, nullptr, nullptr};
        int dstLinesize[4] = {static_cast<int>(frame.width * 4u), 0, 0, 0};
        sws_scale(sws, srcData, srcLinesize, 0, static_cast<int>(frame.height), dstData,
                  dstLinesize);
        sws_freeContext(sws);
        video_internal::applyHdrToneMapRgba8InPlace(rawRgba, frame.hdrTransfer,
                                                    frame.colorPrimaries);
    } else {
        const uint32_t rowBytes = frame.width * 4u;
        const uint32_t stride0 = (frame.stride0 > 0u) ? frame.stride0 : rowBytes;
        if (stride0 < rowBytes ||
            frame.plane0.size() < static_cast<size_t>(stride0) * (frame.height - 1u) + rowBytes) {
            return false;
        }
        rawRgba.resize(static_cast<size_t>(rowBytes) * frame.height);
        if (stride0 == rowBytes) {
            std::memcpy(rawRgba.data(), frame.plane0.data(), rawRgba.size());
        } else {
            for (uint32_t y = 0; y < frame.height; ++y) {
                std::memcpy(rawRgba.data() + static_cast<size_t>(y) * rowBytes,
                            frame.plane0.data() + static_cast<size_t>(y) * stride0, rowBytes);
            }
        }
        unpremultiplyRgba8InPlace(rawRgba);
        video_internal::applyHdrToneMapRgba8InPlace(rawRgba, frame.hdrTransfer,
                                                    frame.colorPrimaries);
    }

    // 1. 先应用容器 Display Matrix 旋正
    std::vector<uint8_t> upright;
    uint32_t uw = 0;
    uint32_t uh = 0;
    video_internal::rotateRgba8(rawRgba.data(), frame.width, frame.height, frame.displayRotationDeg,
                                upright, uw, uh);

    // 2. 按需应用灯箱用户镜像与旋转（镜像在旋转前，与 LightboxOverlay imageFrame 变换顺序一致）
    mirrorRgba8(upright, uw, uh, mirrorX, mirrorY);
    video_internal::rotateRgba8(upright.data(), uw, uh, userRotationDeg, outRgba, outW, outH);
    return !outRgba.empty();
}

}  // namespace miaopic

// ---- ABI v2 / v3 纯 C 不透明播控句柄导出实现 ----

struct MiaoVideoPlayer {
    std::unique_ptr<miaopic::VideoDecoderEngine> engine;
};

namespace {

void decodedFrameFromView(const MiaoVideoFrameView& frame, miaopic::DecodedVideoFrame& copy) {
    if (frame.format == MIAOPIC_VIDEO_FMT_P010) {
        copy.format = miaopic::VideoFrameFormat::P010;
    } else if (frame.format == MIAOPIC_VIDEO_FMT_RGBA8_PREMUL) {
        copy.format = miaopic::VideoFrameFormat::Rgba8Premul;
    } else {
        copy.format = miaopic::VideoFrameFormat::Nv12;
    }
    copy.width = frame.width;
    copy.height = frame.height;
    copy.displayRotationDeg = frame.display_rotation_deg;
    copy.colorMatrix = frame.color_matrix;
    copy.colorFullRange = frame.color_full_range != 0;
    copy.hdrTransfer = frame.hdr_transfer;
    copy.colorPrimaries = frame.color_primaries;
    copy.ptsMs = frame.pts_ms;
    copy.durationMs = frame.duration_ms;
    copy.frameIndex = frame.frame_index;
    copy.stride0 = frame.stride0;
    copy.stride1 = frame.stride1;
    copy.plane0.assign(frame.plane0, frame.plane0 + frame.plane0_size);
    if (frame.plane1 != nullptr && frame.plane1_size > 0) {
        copy.plane1.assign(frame.plane1, frame.plane1 + frame.plane1_size);
    }
}

}  // namespace

extern "C" {

MIAOPIC_VIDEO_API MiaoVideoPlayer* miaopic_video_player_create(
    MiaoVideoFrameCallback on_frame, MiaoVideoStateCallback on_state,
    MiaoVideoErrorCallback on_error, void* user_data) {
    try {
        miaopic::VideoEngineCallbacks cbs;
        cbs.onFrameReady = [on_frame, user_data](std::shared_ptr<const miaopic::DecodedVideoFrame> f) {
            if (on_frame == nullptr || !f) return;
            MiaoVideoFrameView view{};
            switch (f->format) {
                case miaopic::VideoFrameFormat::P010:
                    view.format = static_cast<uint8_t>(MIAOPIC_VIDEO_FMT_P010);
                    break;
                case miaopic::VideoFrameFormat::Rgba8Premul:
                    view.format = static_cast<uint8_t>(MIAOPIC_VIDEO_FMT_RGBA8_PREMUL);
                    break;
                case miaopic::VideoFrameFormat::Nv12:
                default:
                    view.format = static_cast<uint8_t>(MIAOPIC_VIDEO_FMT_NV12);
                    break;
            }
            view.color_matrix = f->colorMatrix;
            view.color_full_range = f->colorFullRange ? 1u : 0u;
            view.hdr_transfer = f->hdrTransfer;
            view.color_primaries = f->colorPrimaries;
            view.width = f->width;
            view.height = f->height;
            view.display_rotation_deg = f->displayRotationDeg;
            view.pts_ms = f->ptsMs;
            view.duration_ms = f->durationMs;
            view.frame_index = f->frameIndex;
            view.plane0 = f->plane0.empty() ? nullptr : f->plane0.data();
            view.plane0_size = f->plane0.size();
            view.stride0 = f->stride0;
            view.plane1 = f->plane1.empty() ? nullptr : f->plane1.data();
            view.plane1_size = f->plane1.size();
            view.stride1 = f->stride1;
            on_frame(&view, user_data);
        };
        cbs.onStateChanged = [on_state, user_data](const miaopic::VideoPlaybackSnapshot& snap) {
            if (on_state == nullptr) return;
            MiaoVideoStateSnapshot out{};
            out.open = snap.open ? 1u : 0u;
            out.playing = snap.playing ? 1u : 0u;
            out.eof = snap.eof ? 1u : 0u;
            out.scrubbing = snap.scrubbing ? 1u : 0u;
            out.muted = snap.muted ? 1u : 0u;
            out.loop = snap.loop ? 1u : 0u;
            out.volume = snap.volume;
            out.speed = snap.speed;
            out.position_ms = snap.positionMs;
            out.duration_ms = snap.durationMs;
            out.current_frame = snap.currentFrame;
            out.frame_count = snap.frameCount;
            out.fps = snap.fps;
            out.info = snap.info;
            if (!snap.errorMessage.empty()) {
                const size_t n =
                    std::min(snap.errorMessage.size(), sizeof(out.error_message) - 1u);
                std::memcpy(out.error_message, snap.errorMessage.data(), n);
                out.error_message[n] = '\0';
            }
            on_state(&out, user_data);
        };
        cbs.onError = [on_error, user_data](const std::string& err) {
            if (on_error == nullptr) return;
            on_error(err.c_str(), user_data);
        };

        auto* handle = new MiaoVideoPlayer();
        handle->engine = std::make_unique<miaopic::VideoDecoderEngine>(std::move(cbs));
        return handle;
    } catch (...) {
        return nullptr;
    }
}

MIAOPIC_VIDEO_API void miaopic_video_player_destroy(MiaoVideoPlayer* player) {
    if (player == nullptr) return;
    try {
        player->engine.reset();
        delete player;
    } catch (...) {
    }
}

MIAOPIC_VIDEO_API void miaopic_video_player_open(MiaoVideoPlayer* player, const char* path_utf8,
                                                 uint8_t auto_play) {
    if (player == nullptr || !player->engine || path_utf8 == nullptr) return;
    try {
        player->engine->open(std::string(path_utf8), auto_play != 0);
    } catch (...) {
    }
}

MIAOPIC_VIDEO_API void miaopic_video_player_close(MiaoVideoPlayer* player) {
    if (player == nullptr || !player->engine) return;
    try {
        player->engine->close();
    } catch (...) {
    }
}

MIAOPIC_VIDEO_API void miaopic_video_player_play(MiaoVideoPlayer* player) {
    if (player == nullptr || !player->engine) return;
    try {
        player->engine->play();
    } catch (...) {
    }
}

MIAOPIC_VIDEO_API void miaopic_video_player_pause(MiaoVideoPlayer* player) {
    if (player == nullptr || !player->engine) return;
    try {
        player->engine->pause();
    } catch (...) {
    }
}

MIAOPIC_VIDEO_API void miaopic_video_player_toggle_play(MiaoVideoPlayer* player) {
    if (player == nullptr || !player->engine) return;
    try {
        player->engine->togglePlay();
    } catch (...) {
    }
}

MIAOPIC_VIDEO_API void miaopic_video_player_set_speed(MiaoVideoPlayer* player, double speed) {
    if (player == nullptr || !player->engine) return;
    try {
        player->engine->setSpeed(speed);
    } catch (...) {
    }
}

MIAOPIC_VIDEO_API void miaopic_video_player_set_volume(MiaoVideoPlayer* player, double volume) {
    if (player == nullptr || !player->engine) return;
    try {
        player->engine->setVolume(volume);
    } catch (...) {
    }
}

MIAOPIC_VIDEO_API void miaopic_video_player_set_muted(MiaoVideoPlayer* player, uint8_t muted) {
    if (player == nullptr || !player->engine) return;
    try {
        player->engine->setMuted(muted != 0);
    } catch (...) {
    }
}

MIAOPIC_VIDEO_API void miaopic_video_player_set_loop(MiaoVideoPlayer* player, uint8_t loop) {
    if (player == nullptr || !player->engine) return;
    try {
        player->engine->setLoop(loop != 0);
    } catch (...) {
    }
}

MIAOPIC_VIDEO_API void miaopic_video_player_begin_scrub(MiaoVideoPlayer* player) {
    if (player == nullptr || !player->engine) return;
    try {
        player->engine->beginScrub();
    } catch (...) {
    }
}

MIAOPIC_VIDEO_API void miaopic_video_player_scrub_to_ms(MiaoVideoPlayer* player,
                                                        int64_t target_ms) {
    if (player == nullptr || !player->engine) return;
    try {
        player->engine->scrubToMs(target_ms);
    } catch (...) {
    }
}

MIAOPIC_VIDEO_API void miaopic_video_player_end_scrub(MiaoVideoPlayer* player, int64_t target_ms) {
    if (player == nullptr || !player->engine) return;
    try {
        player->engine->endScrub(target_ms);
    } catch (...) {
    }
}

MIAOPIC_VIDEO_API void miaopic_video_player_seek_accurate_ms(MiaoVideoPlayer* player,
                                                             int64_t target_ms) {
    if (player == nullptr || !player->engine) return;
    try {
        player->engine->seekAccurateMs(target_ms);
    } catch (...) {
    }
}

MIAOPIC_VIDEO_API void miaopic_video_player_step_forward(MiaoVideoPlayer* player) {
    if (player == nullptr || !player->engine) return;
    try {
        player->engine->stepForward();
    } catch (...) {
    }
}

MIAOPIC_VIDEO_API void miaopic_video_player_step_backward(MiaoVideoPlayer* player) {
    if (player == nullptr || !player->engine) return;
    try {
        player->engine->stepBackward();
    } catch (...) {
    }
}

MIAOPIC_VIDEO_API int32_t miaopic_video_convert_frame_to_rgba8(
    const MiaoVideoFrameView* frame, uint8_t mirror_x, uint8_t mirror_y,
    int32_t user_rotation_deg, uint8_t** out_rgba, uint32_t* out_width, uint32_t* out_height,
    size_t* out_len) {
    if (frame == nullptr || out_rgba == nullptr || out_width == nullptr || out_height == nullptr ||
        out_len == nullptr) {
        return -1;
    }
    *out_rgba = nullptr;
    *out_width = 0;
    *out_height = 0;
    *out_len = 0;
    if (frame->width == 0 || frame->height == 0 || frame->plane0 == nullptr ||
        frame->plane0_size == 0) {
        return -2;
    }
    try {
        miaopic::DecodedVideoFrame copy;
        decodedFrameFromView(*frame, copy);

        std::vector<uint8_t> rgba;
        uint32_t w = 0;
        uint32_t h = 0;
        if (!miaopic::VideoDecoderEngine::convertFrameToRgba8(
                copy, mirror_x != 0, mirror_y != 0, user_rotation_deg, rgba, w, h) ||
            rgba.empty() || w == 0 || h == 0) {
            return -3;
        }
        auto* buf = static_cast<uint8_t*>(std::malloc(rgba.size()));
        if (buf == nullptr) return -4;
        std::memcpy(buf, rgba.data(), rgba.size());
        *out_rgba = buf;
        *out_width = w;
        *out_height = h;
        *out_len = rgba.size();
        return 0;
    } catch (...) {
        return -5;
    }
}

MIAOPIC_VIDEO_API int32_t miaopic_video_player_get_hdr_metadata(
    MiaoVideoPlayer* player, MiaoVideoHdrMetadata* out_hdr) {
    if (player == nullptr || !player->engine || out_hdr == nullptr) {
        return -1;
    }
    try {
        *out_hdr = player->engine->hdrMetadata();
        return 0;
    } catch (...) {
        return -2;
    }
}

MIAOPIC_VIDEO_API int32_t miaopic_video_convert_frame_to_rgba16f(
    const MiaoVideoFrameView* frame, uint8_t mirror_x, uint8_t mirror_y,
    int32_t user_rotation_deg, uint16_t** out_rgba16f, uint32_t* out_width, uint32_t* out_height,
    size_t* out_byte_len, float* out_peak_nits) {
    if (frame == nullptr || out_rgba16f == nullptr || out_width == nullptr ||
        out_height == nullptr || out_byte_len == nullptr) {
        return -1;
    }
    *out_rgba16f = nullptr;
    *out_width = 0;
    *out_height = 0;
    *out_byte_len = 0;
    if (out_peak_nits != nullptr) {
        *out_peak_nits = miaopic::video_internal::kSdrRefWhiteNits;
    }
    if (frame->width == 0 || frame->height == 0 || frame->plane0 == nullptr ||
        frame->plane0_size == 0) {
        return -2;
    }
    try {
        miaopic::DecodedVideoFrame copy;
        decodedFrameFromView(*frame, copy);

        std::vector<uint16_t> rgba16f;
        uint32_t w = 0;
        uint32_t h = 0;
        float peakNits = miaopic::video_internal::kSdrRefWhiteNits;
        if (!miaopic::VideoDecoderEngine::convertFrameToRgba16f(
                copy, mirror_x != 0, mirror_y != 0, user_rotation_deg, rgba16f, w, h, &peakNits) ||
            rgba16f.empty() || w == 0 || h == 0) {
            return -3;
        }
        const size_t byteLen = rgba16f.size() * sizeof(uint16_t);
        auto* buf = static_cast<uint16_t*>(std::malloc(byteLen));
        if (buf == nullptr) return -4;
        std::memcpy(buf, rgba16f.data(), byteLen);
        *out_rgba16f = buf;
        *out_width = w;
        *out_height = h;
        *out_byte_len = byteLen;
        if (out_peak_nits != nullptr) {
            *out_peak_nits = peakNits;
        }
        return 0;
    } catch (...) {
        return -5;
    }
}

}  // extern "C"
