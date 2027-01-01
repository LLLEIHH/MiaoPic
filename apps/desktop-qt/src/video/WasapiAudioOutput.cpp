#include "video/WasapiAudioOutput.h"

#include <algorithm>
#include <cmath>
#include <cstring>

#if defined(_WIN32)
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <audioclient.h>
#include <mmdeviceapi.h>
#include <windows.h>
#endif

extern "C" {
#include "sonic.h"
}

namespace miaopic {

namespace {

#if defined(_WIN32)
template <typename T>
void safeRelease(T*& p) noexcept {
    if (p != nullptr) {
        p->Release();
        p = nullptr;
    }
}
#endif

constexpr double kMinSpeed = 0.25;
constexpr double kMaxSpeed = 4.0;

}  // namespace

WasapiAudioOutput::WasapiAudioOutput() = default;

WasapiAudioOutput::~WasapiAudioOutput() {
    close();
}

bool WasapiAudioOutput::open(int targetSampleRate, int targetChannels) {
    close();
    m_sampleRate = std::clamp(targetSampleRate, 8000, 192000);
    m_channels = std::clamp(targetChannels, 1, 2);
    m_stop.store(false, std::memory_order_release);
    m_playing.store(false, std::memory_order_release);
    m_clockValid.store(false, std::memory_order_release);
    m_clockMs.store(0, std::memory_order_release);

#if defined(_WIN32)
    m_wakeEvent = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    if (m_wakeEvent == nullptr) {
        return false;
    }

    // 在工作线程内初始化 COM + WASAPI，确保音频设备生命周期完全受控
    std::atomic_bool initDone{false};
    std::atomic_bool initOk{false};

    m_thread = std::thread([this, &initDone, &initOk]() {
        const HRESULT coHr = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
        const bool needUninit = SUCCEEDED(coHr);

        IMMDeviceEnumerator* enumerator = nullptr;
        IMMDevice* device = nullptr;
        IAudioClient* audioClient = nullptr;
        IAudioRenderClient* renderClient = nullptr;
        UINT32 bufferFrames = 0;

        auto cleanup = [&]() {
            if (audioClient != nullptr) {
                audioClient->Stop();
            }
            safeRelease(renderClient);
            safeRelease(audioClient);
            safeRelease(device);
            safeRelease(enumerator);
            {
                std::lock_guard<std::mutex> lock(m_mu);
                if (m_sonic != nullptr) {
                    sonicDestroyStream(m_sonic);
                    m_sonic = nullptr;
                }
            }
            if (needUninit) {
                CoUninitialize();
            }
        };

        HRESULT hr = CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_ALL,
                                      __uuidof(IMMDeviceEnumerator),
                                      reinterpret_cast<void**>(&enumerator));
        if (SUCCEEDED(hr) && enumerator != nullptr) {
            hr = enumerator->GetDefaultAudioEndpoint(eRender, eConsole, &device);
        }
        if (SUCCEEDED(hr) && device != nullptr) {
            hr = device->Activate(__uuidof(IAudioClient), CLSCTX_ALL, nullptr,
                                  reinterpret_cast<void**>(&audioClient));
        }

        WAVEFORMATEXTENSIBLE wfex{};
        wfex.Format.wFormatTag = WAVE_FORMAT_EXTENSIBLE;
        wfex.Format.nChannels = static_cast<WORD>(m_channels);
        wfex.Format.nSamplesPerSec = static_cast<DWORD>(m_sampleRate);
        wfex.Format.wBitsPerSample = 32;
        wfex.Format.nBlockAlign =
            static_cast<WORD>(wfex.Format.nChannels * (wfex.Format.wBitsPerSample / 8));
        wfex.Format.nAvgBytesPerSec = wfex.Format.nSamplesPerSec * wfex.Format.nBlockAlign;
        wfex.Format.cbSize = sizeof(WAVEFORMATEXTENSIBLE) - sizeof(WAVEFORMATEX);
        wfex.Samples.wValidBitsPerSample = 32;
        wfex.dwChannelMask = (m_channels == 1) ? SPEAKER_FRONT_CENTER
                                               : (SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT);
        wfex.SubFormat = KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;

        constexpr REFERENCE_TIME kBufferDuration = 600'000;  // 60ms 共享缓冲
        if (SUCCEEDED(hr) && audioClient != nullptr) {
            const DWORD flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK |
                                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM |
                                AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            hr = audioClient->Initialize(AUDCLNT_SHAREMODE_SHARED, flags, kBufferDuration, 0,
                                         &wfex.Format, nullptr);
            if (FAILED(hr)) {
                // 部分老旧驱动回退至原生混音格式
                WAVEFORMATEX* mixFmt = nullptr;
                if (SUCCEEDED(audioClient->GetMixFormat(&mixFmt)) && mixFmt != nullptr) {
                    m_sampleRate = static_cast<int>(mixFmt->nSamplesPerSec);
                    m_channels = std::min<int>(2, static_cast<int>(mixFmt->nChannels));
                    wfex.Format.nChannels = static_cast<WORD>(m_channels);
                    wfex.Format.nSamplesPerSec = static_cast<DWORD>(m_sampleRate);
                    wfex.Format.nBlockAlign = static_cast<WORD>(m_channels * 4);
                    wfex.Format.nAvgBytesPerSec =
                        wfex.Format.nSamplesPerSec * wfex.Format.nBlockAlign;
                    wfex.dwChannelMask = (m_channels == 1)
                                             ? SPEAKER_FRONT_CENTER
                                             : (SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT);
                    CoTaskMemFree(mixFmt);
                    hr = audioClient->Initialize(AUDCLNT_SHAREMODE_SHARED,
                                                 AUDCLNT_STREAMFLAGS_EVENTCALLBACK |
                                                     AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
                                                 kBufferDuration, 0, &wfex.Format, nullptr);
                }
            }
        }
        if (SUCCEEDED(hr) && audioClient != nullptr) {
            hr = audioClient->SetEventHandle(static_cast<HANDLE>(m_wakeEvent));
        }
        if (SUCCEEDED(hr) && audioClient != nullptr) {
            hr = audioClient->GetBufferSize(&bufferFrames);
        }
        if (SUCCEEDED(hr) && audioClient != nullptr) {
            hr = audioClient->GetService(__uuidof(IAudioRenderClient),
                                         reinterpret_cast<void**>(&renderClient));
        }

        if (FAILED(hr) || renderClient == nullptr || bufferFrames == 0) {
            cleanup();
            initOk.store(false, std::memory_order_release);
            initDone.store(true, std::memory_order_release);
            return;
        }

        {
            std::lock_guard<std::mutex> lock(m_mu);
            resetSonicLocked();
        }

        m_open.store(true, std::memory_order_release);
        initOk.store(true, std::memory_order_release);
        initDone.store(true, std::memory_order_release);

        bool clientStarted = false;
        std::vector<float> tmpOut;

        while (!m_stop.load(std::memory_order_acquire)) {
            const bool wantPlay = m_playing.load(std::memory_order_acquire);

            bool doFlush = false;
            {
                std::lock_guard<std::mutex> lock(m_mu);
                if (m_flushRequested) {
                    doFlush = true;
                    m_flushRequested = false;
                    m_chunks.clear();
                    m_queuedFrames = 0;
                    m_hasClock = false;
                    m_clockValid.store(false, std::memory_order_release);
                    resetSonicLocked();
                }
            }
            if (doFlush) {
                if (clientStarted) {
                    audioClient->Stop();
                    clientStarted = false;
                }
                audioClient->Reset();
            }

            if (!wantPlay) {
                if (clientStarted) {
                    audioClient->Stop();
                    clientStarted = false;
                }
                WaitForSingleObject(static_cast<HANDLE>(m_wakeEvent), 25);
                continue;
            }

            if (!clientStarted) {
                // 启动前先预填充零静音防首帧爆音
                UINT32 pad = 0;
                if (SUCCEEDED(audioClient->GetCurrentPadding(&pad)) && pad == 0) {
                    const UINT32 prefill = std::min<UINT32>(bufferFrames / 4, 512);
                    BYTE* data = nullptr;
                    if (prefill > 0 && SUCCEEDED(renderClient->GetBuffer(prefill, &data)) &&
                        data != nullptr) {
                        std::memset(data, 0, static_cast<size_t>(prefill) * m_channels * sizeof(float));
                        renderClient->ReleaseBuffer(prefill, AUDCLNT_BUFFERFLAGS_SILENT);
                    }
                }
                if (SUCCEEDED(audioClient->Start())) {
                    clientStarted = true;
                } else {
                    WaitForSingleObject(static_cast<HANDLE>(m_wakeEvent), 20);
                    continue;
                }
            }

            UINT32 padding = 0;
            hr = audioClient->GetCurrentPadding(&padding);
            if (FAILED(hr)) {
                // 设备失效时退出循环，降级无声时钟
                break;
            }

            const UINT32 avail = (bufferFrames > padding) ? (bufferFrames - padding) : 0;
            if (avail > 0) {
                tmpOut.resize(static_cast<size_t>(avail) * m_channels);
                size_t gotFrames = 0;
                double curSpeed = 1.0;
                double pulledPts = 0.0;
                bool hasClk = false;
                int sonicPendingOut = 0;

                {
                    std::lock_guard<std::mutex> lock(m_mu);
                    curSpeed = m_speed;
                    pullStretchedFramesLocked(tmpOut.data(), avail, gotFrames);
                    hasClk = m_hasClock;
                    pulledPts = m_lastPulledPtsMs;
                    sonicPendingOut = (m_sonic != nullptr) ? sonicSamplesAvailable(m_sonic) : 0;
                }

                BYTE* dstBytes = nullptr;
                if (SUCCEEDED(renderClient->GetBuffer(avail, &dstBytes)) && dstBytes != nullptr) {
                    auto* dstFloat = reinterpret_cast<float*>(dstBytes);
                    const bool muted = m_muted.load(std::memory_order_acquire);
                    const float gain = muted ? 0.0f
                                             : static_cast<float>(std::clamp(
                                                   m_volume.load(std::memory_order_acquire), 0.0, 1.0));
                    if (gotFrames == 0 || gain <= 0.0001f) {
                        std::memset(dstFloat, 0,
                                    static_cast<size_t>(avail) * m_channels * sizeof(float));
                        renderClient->ReleaseBuffer(avail, AUDCLNT_BUFFERFLAGS_SILENT);
                    } else {
                        const size_t totalSamples = gotFrames * static_cast<size_t>(m_channels);
                        for (size_t i = 0; i < totalSamples; ++i) {
                            dstFloat[i] = std::clamp(tmpOut[i] * gain, -1.0f, 1.0f);
                        }
                        if (gotFrames < avail) {
                            std::memset(dstFloat + totalSamples, 0,
                                        static_cast<size_t>(avail - gotFrames) * m_channels *
                                            sizeof(float));
                        }
                        renderClient->ReleaseBuffer(avail, 0);
                    }
                }

                if (hasClk && m_sampleRate > 0) {
                    const double outLatencyFrames =
                        static_cast<double>(padding + gotFrames) +
                        static_cast<double>(sonicPendingOut);
                    const double latencyMs =
                        (outLatencyFrames * curSpeed * 1000.0) / static_cast<double>(m_sampleRate);
                    const int64_t playedMs =
                        std::max<int64_t>(0, static_cast<int64_t>(std::llround(pulledPts - latencyMs)));
                    m_clockMs.store(playedMs, std::memory_order_release);
                    m_clockValid.store(true, std::memory_order_release);
                }
            }

            WaitForSingleObject(static_cast<HANDLE>(m_wakeEvent), 12);
        }

        m_open.store(false, std::memory_order_release);
        cleanup();
    });

    while (!initDone.load(std::memory_order_acquire)) {
        Sleep(1);
    }
    if (!initOk.load(std::memory_order_acquire)) {
        close();
        return false;
    }
    return true;
#else
    return false;
#endif
}

void WasapiAudioOutput::close() {
    m_stop.store(true, std::memory_order_release);
    m_playing.store(false, std::memory_order_release);
#if defined(_WIN32)
    if (m_wakeEvent != nullptr) {
        SetEvent(static_cast<HANDLE>(m_wakeEvent));
    }
#endif
    if (m_thread.joinable()) {
        m_thread.join();
    }
#if defined(_WIN32)
    if (m_wakeEvent != nullptr) {
        CloseHandle(static_cast<HANDLE>(m_wakeEvent));
        m_wakeEvent = nullptr;
    }
#endif
    std::lock_guard<std::mutex> lock(m_mu);
    m_chunks.clear();
    m_queuedFrames = 0;
    m_hasClock = false;
    m_clockValid.store(false, std::memory_order_release);
    m_open.store(false, std::memory_order_release);
}

void WasapiAudioOutput::pushPcm(int64_t ptsMs, std::vector<float>&& interleavedSamples) {
    if (!m_open.load(std::memory_order_acquire) || interleavedSamples.empty() || m_channels <= 0) {
        return;
    }
    const size_t frames = interleavedSamples.size() / static_cast<size_t>(m_channels);
    if (frames == 0) return;

    {
        std::lock_guard<std::mutex> lock(m_mu);
        m_chunks.push_back(PcmChunk{ptsMs, std::move(interleavedSamples), 0});
        m_queuedFrames += frames;
    }
#if defined(_WIN32)
    if (m_wakeEvent != nullptr) {
        SetEvent(static_cast<HANDLE>(m_wakeEvent));
    }
#endif
}

int64_t WasapiAudioOutput::queuedInputMs() const noexcept {
    std::lock_guard<std::mutex> lock(m_mu);
    if (m_sampleRate <= 0) return 0;
    return static_cast<int64_t>((static_cast<double>(m_queuedFrames) * 1000.0) /
                                static_cast<double>(m_sampleRate));
}

void WasapiAudioOutput::setPlaying(bool playing) {
    m_playing.store(playing, std::memory_order_release);
#if defined(_WIN32)
    if (m_wakeEvent != nullptr) {
        SetEvent(static_cast<HANDLE>(m_wakeEvent));
    }
#endif
}

void WasapiAudioOutput::setSpeed(double speed) {
    const double clamped = std::clamp(speed, kMinSpeed, kMaxSpeed);
    {
        std::lock_guard<std::mutex> lock(m_mu);
        m_speed = clamped;
        if (m_sonic != nullptr) {
            sonicSetSpeed(m_sonic, static_cast<float>(clamped));
        }
    }
}

void WasapiAudioOutput::setVolume(double volume) {
    m_volume.store(std::clamp(volume, 0.0, 1.0), std::memory_order_release);
}

void WasapiAudioOutput::setMuted(bool muted) {
    m_muted.store(muted, std::memory_order_release);
}

void WasapiAudioOutput::flush() {
    {
        std::lock_guard<std::mutex> lock(m_mu);
        m_flushRequested = true;
        m_chunks.clear();
        m_queuedFrames = 0;
        m_hasClock = false;
        m_clockValid.store(false, std::memory_order_release);
    }
#if defined(_WIN32)
    if (m_wakeEvent != nullptr) {
        SetEvent(static_cast<HANDLE>(m_wakeEvent));
    }
#endif
}

bool WasapiAudioOutput::clockMs(int64_t& outMs) const noexcept {
    if (!m_clockValid.load(std::memory_order_acquire)) return false;
    outMs = m_clockMs.load(std::memory_order_acquire);
    return true;
}

void WasapiAudioOutput::resetSonicLocked() {
    if (m_sonic != nullptr) {
        sonicDestroyStream(m_sonic);
        m_sonic = nullptr;
    }
    if (m_sampleRate > 0 && m_channels > 0) {
        m_sonic = sonicCreateStream(m_sampleRate, m_channels);
        if (m_sonic != nullptr) {
            sonicSetSpeed(m_sonic, static_cast<float>(m_speed));
            sonicSetPitch(m_sonic, 1.0f);
            sonicSetRate(m_sonic, 1.0f);
            sonicSetQuality(m_sonic, 1);
        }
    }
}

void WasapiAudioOutput::pullStretchedFramesLocked(float* dst, size_t framesNeeded,
                                                  size_t& outFrames) {
    outFrames = 0;
    if (framesNeeded == 0 || m_channels <= 0 || m_sampleRate <= 0) return;

    const bool useSonic = (m_sonic != nullptr) && (std::abs(m_speed - 1.0) > 0.005);

    auto popInput = [&](float* target, size_t maxFrames) -> size_t {
        size_t pulled = 0;
        while (pulled < maxFrames && !m_chunks.empty()) {
            auto& front = m_chunks.front();
            const size_t chunkFrames = front.samples.size() / static_cast<size_t>(m_channels);
            const size_t rem = (chunkFrames > front.frameOffset) ? (chunkFrames - front.frameOffset) : 0;
            if (rem == 0) {
                m_chunks.pop_front();
                continue;
            }
            const size_t take = std::min(rem, maxFrames - pulled);
            std::memcpy(target + pulled * static_cast<size_t>(m_channels),
                        front.samples.data() + front.frameOffset * static_cast<size_t>(m_channels),
                        take * static_cast<size_t>(m_channels) * sizeof(float));
            front.frameOffset += take;
            pulled += take;
            m_queuedFrames = (m_queuedFrames >= take) ? (m_queuedFrames - take) : 0;

            const double chunkEndPtsMs =
                static_cast<double>(front.ptsMs) +
                (static_cast<double>(front.frameOffset) * 1000.0) /
                    static_cast<double>(m_sampleRate);
            m_lastPulledPtsMs = chunkEndPtsMs;
            m_hasClock = true;

            if (front.frameOffset >= chunkFrames) {
                m_chunks.pop_front();
            }
        }
        return pulled;
    };

    if (!useSonic) {
        // 1.0x 原速直通：若此前开启过 Sonic，先排空残留输出再无缝直通
        if (m_sonic != nullptr && sonicSamplesAvailable(m_sonic) > 0) {
            const int drained =
                sonicReadFloatFromStream(m_sonic, dst, static_cast<int>(framesNeeded));
            if (drained > 0) {
                outFrames += static_cast<size_t>(drained);
            }
        }
        if (outFrames < framesNeeded) {
            outFrames += popInput(dst + outFrames * static_cast<size_t>(m_channels),
                                  framesNeeded - outFrames);
        }
        return;
    }

    // 变速不变调模式：向 Sonic 喂入输入帧直至可读帧满足 framesNeeded 或输入耗尽
    std::vector<float> feedBuf;
    constexpr size_t kFeedBlock = 1024;
    feedBuf.resize(kFeedBlock * static_cast<size_t>(m_channels));

    while (outFrames < framesNeeded) {
        const int avail = sonicSamplesAvailable(m_sonic);
        if (avail > 0) {
            const int want = static_cast<int>(framesNeeded - outFrames);
            const int got = sonicReadFloatFromStream(
                m_sonic, dst + outFrames * static_cast<size_t>(m_channels), want);
            if (got > 0) {
                outFrames += static_cast<size_t>(got);
                continue;
            }
        }
        const size_t fed = popInput(feedBuf.data(), kFeedBlock);
        if (fed == 0) {
            break;
        }
        sonicWriteFloatToStream(m_sonic, feedBuf.data(), static_cast<int>(fed));
    }
}

}  // namespace miaopic
