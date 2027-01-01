#pragma once

#include <atomic>
#include <condition_variable>
#include <cstdint>
#include <deque>
#include <mutex>
#include <thread>
#include <vector>

struct sonicStreamStruct;

namespace miaopic {

/// 原生 Windows WASAPI 共享模式浮点立体声音频输出 + Sonic 变速不变调引擎。
/// - 内置独立事件驱动泵线程（零轮询、零外部音频库依赖）；
/// - 0.25x ~ 3.0x 倍速下通过 Apache-2.0 Sonic 保持自然音高，不产生“花栗鼠”变调；
/// - 基于硬件缓冲延迟提供精确媒体播放时钟 `clockMs()`，供视频帧做毫秒级音画同步。
class WasapiAudioOutput {
public:
    WasapiAudioOutput();
    ~WasapiAudioOutput();

    WasapiAudioOutput(const WasapiAudioOutput&) = delete;
    WasapiAudioOutput& operator=(const WasapiAudioOutput&) = delete;

    /// 初始化音频设备（失败时静默降级为无声模式，不阻断无声卡/离屏测试环境）。
    bool open(int targetSampleRate = 48000, int targetChannels = 2);
    void close();

    [[nodiscard]] bool isOpen() const noexcept { return m_open.load(std::memory_order_acquire); }
    [[nodiscard]] int sampleRate() const noexcept { return m_sampleRate; }
    [[nodiscard]] int channels() const noexcept { return m_channels; }

    /// 推送已重采样为交错 float32（`channels` 声道、`sampleRate` Hz）的音频帧块。
    void pushPcm(int64_t ptsMs, std::vector<float>&& interleavedSamples);

    /// 当前尚未送出 WASAPI 的输入缓冲时长（毫秒），供解码线程做背压节流。
    [[nodiscard]] int64_t queuedInputMs() const noexcept;

    void setPlaying(bool playing);
    void setSpeed(double speed);
    void setVolume(double volume);
    void setMuted(bool muted);
    void flush();

    /// 返回当前实际播放到的媒体时间戳（毫秒）；无有效锚点时返回 false。
    [[nodiscard]] bool clockMs(int64_t& outMs) const noexcept;

private:
    struct PcmChunk {
        int64_t ptsMs = 0;
        std::vector<float> samples;
        size_t frameOffset = 0;
    };

    void pumpLoop();
    void resetSonicLocked();
    void pullStretchedFramesLocked(float* dst, size_t framesNeeded, size_t& outFrames);

    int m_sampleRate = 48000;
    int m_channels = 2;
    std::atomic_bool m_open{false};
    std::atomic_bool m_stop{false};
    std::atomic_bool m_playing{false};
    std::atomic<double> m_volume{1.0};
    std::atomic_bool m_muted{false};

    mutable std::mutex m_mu;
    std::condition_variable m_cv;
    std::deque<PcmChunk> m_chunks;
    size_t m_queuedFrames = 0;
    double m_speed = 1.0;
    bool m_flushRequested = false;

    sonicStreamStruct* m_sonic = nullptr;
    bool m_hasClock = false;
    double m_lastPulledPtsMs = 0.0;
    std::atomic<int64_t> m_clockMs{0};
    std::atomic_bool m_clockValid{false};

    void* m_wakeEvent = nullptr;
    std::thread m_thread;
};

}  // namespace miaopic
