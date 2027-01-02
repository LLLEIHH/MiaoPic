#pragma once

#include <cstdint>
#include <functional>
#include <memory>
#include <string>
#include <vector>

#include "video/MiaopicVideoAbi.h"

namespace miaopic {

enum class VideoFrameFormat : uint8_t {
    Nv12 = 0,          // plane0 = Y (R8), plane1 = interleaved UV (RG8)
    Rgba8Premul = 1,   // plane0 = RGBA8888 Premultiplied（带透明通道或特殊格式）
    P010 = 2           // plane0 = Y (R16 LE, 高 10 位有效), plane1 = interleaved UV (RG16 LE, 高 10 位有效)
};

struct DecodedVideoFrame {
    VideoFrameFormat format = VideoFrameFormat::Nv12;
    uint32_t width = 0;           // 原始编码像素宽（展示旋转前）
    uint32_t height = 0;          // 原始编码像素高（展示旋转前）
    int displayRotationDeg = 0;   // 0 / 90 / 180 / 270（GPU 展示旋正角）
    uint8_t colorMatrix = MIAOPIC_VIDEO_MATRIX_BT709;
    bool colorFullRange = false;
    uint8_t hdrTransfer = 0;     // 0 = SDR, 1 = PQ (ST.2084), 2 = HLG (ARIB STD-B67)
    uint8_t colorPrimaries = 0;  // 0 = BT.709/sRGB, 1 = BT.2020, 2 = Display-P3
    int64_t ptsMs = 0;
    int64_t durationMs = 33;
    int64_t frameIndex = 0;

    // Nv12: plane0 = Y (size >= stride0 * height), plane1 = UV (size >= stride1 * (height/2))
    // P010: plane0 = Y16 (size >= stride0 * height), plane1 = UV16 (size >= stride1 * (height/2))
    // Rgba8Premul: plane0 = RGBA8 (size >= stride0 * height)
    std::vector<uint8_t> plane0;
    uint32_t stride0 = 0;
    std::vector<uint8_t> plane1;
    uint32_t stride1 = 0;

    [[nodiscard]] uint32_t displayWidth() const noexcept {
        return (displayRotationDeg == 90 || displayRotationDeg == 270) ? height : width;
    }
    [[nodiscard]] uint32_t displayHeight() const noexcept {
        return (displayRotationDeg == 90 || displayRotationDeg == 270) ? width : height;
    }
    [[nodiscard]] size_t memoryBytes() const noexcept {
        return plane0.size() + plane1.size() + sizeof(DecodedVideoFrame);
    }
};

struct VideoPlaybackSnapshot {
    bool open = false;
    bool playing = false;
    bool eof = false;
    bool scrubbing = false;
    bool muted = false;
    double volume = 1.0;
    double speed = 1.0;
    bool loop = false;
    int64_t positionMs = 0;
    int64_t durationMs = 0;
    int64_t currentFrame = 0;
    int64_t frameCount = 0;
    double fps = 30.0;
    MiaoVideoProbeInfo info{};
    std::string errorMessage;
};

struct VideoEngineCallbacks {
    std::function<void(std::shared_ptr<const DecodedVideoFrame>)> onFrameReady;
    std::function<void(const VideoPlaybackSnapshot&)> onStateChanged;
    std::function<void(const std::string&)> onError;
};

/// 基于 FFmpeg 8.1 + WASAPI + Sonic 的高精度桌面视频解码与播控引擎（编译于 miaopic_video.dll）。
/// 支持：D3D11VA 硬解自动降级软解、播放/暂停、0.25x–3.0x 变速不变调倍速、
/// 低延迟关键帧拖拽预览 + 松手精准定位、基于 GOP 环形帧缓存的 0ms ±1 逐帧步进与原始全分辨截帧。
class MIAOPIC_VIDEO_API VideoDecoderEngine {
public:
    explicit VideoDecoderEngine(VideoEngineCallbacks callbacks);
    ~VideoDecoderEngine();

    VideoDecoderEngine(const VideoDecoderEngine&) = delete;
    VideoDecoderEngine& operator=(const VideoDecoderEngine&) = delete;

    void open(const std::string& pathUtf8, bool autoPlay);
    void close();

    void play();
    void pause();
    void togglePlay();

    void setSpeed(double speed);
    void setVolume(double volume);
    void setMuted(bool muted);
    void setLoop(bool loop);

    /// 拖动进度条期间的低延迟关键帧预览定位（自动合并连续请求）。
    void beginScrub();
    void scrubToMs(int64_t targetMs);
    void endScrub(int64_t targetMs);

    /// 精准时间点定位（例如点击进度条、快进/快退 5 秒）。
    void seekAccurateMs(int64_t targetMs);

    /// 精确逐帧步进（自动暂停并静音）：+1 下一帧 / -1 上一帧（命中 GOP 环形缓存 0ms 瞬回）。
    void stepForward();
    void stepBackward();

    /// 返回当前画面帧的拷贝引用（线程安全，供截图/复制当前帧零等待直取）。
    [[nodiscard]] std::shared_ptr<const DecodedVideoFrame> currentFrame() const;

    /// 返回当前视频流的 HDR 静态元数据快照（线程安全，含 MaxCLL / Mastering Display / 推荐峰值亮度）。
    [[nodiscard]] MiaoVideoHdrMetadata hdrMetadata() const;

    /// 将指定 DecodedVideoFrame 以原始全分辨率转换为非预乘 RGBA8（已应用容器旋正 + 可选用户镜像/旋转）。
    static bool convertFrameToRgba8(const DecodedVideoFrame& frame, bool mirrorX, bool mirrorY,
                                    int userRotationDeg, std::vector<uint8_t>& outRgba,
                                    uint32_t& outW, uint32_t& outH);

    /// 将指定 DecodedVideoFrame 以原始全分辨率转换为线性 Rec.709 (scRGB, 1.0 = 203 nits) RGBA16F
    /// （支持 P010 / NV12 / RGBA8，已应用容器旋正 + 可选用户镜像/旋转，并输出实测峰值亮度 nits）。
    static bool convertFrameToRgba16f(const DecodedVideoFrame& frame, bool mirrorX, bool mirrorY,
                                      int userRotationDeg, std::vector<uint16_t>& outRgba16f,
                                      uint32_t& outW, uint32_t& outH,
                                      float* outPeakNits = nullptr);

private:
    struct Impl;
    std::unique_ptr<Impl> m_impl;
};

}  // namespace miaopic
