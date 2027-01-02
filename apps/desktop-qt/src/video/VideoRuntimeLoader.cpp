#include "video/VideoRuntimeLoader.h"

#include <QCoreApplication>
#include <QDir>
#include <QFileInfo>
#include <QStandardPaths>
#include <QStringList>

#include <cstring>

#include "miaopic_ffi.h"

#ifdef Q_OS_WIN
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#else
#include <dlfcn.h>
#endif

namespace miaopic {

namespace {

QString videoDllFileName() {
#ifdef Q_OS_WIN
    return QStringLiteral("miaopic_video.dll");
#elif defined(Q_OS_MACOS)
    return QStringLiteral("libmiaopic_video.dylib");
#else
    return QStringLiteral("libmiaopic_video.so");
#endif
}

template <typename Fn>
bool resolveSym(void* handle, const char* name, Fn& out) {
#ifdef Q_OS_WIN
    FARPROC p = GetProcAddress(reinterpret_cast<HMODULE>(handle), name);
    if (p == nullptr) return false;
    out = reinterpret_cast<Fn>(p);
    return true;
#else
    void* p = dlsym(handle, name);
    if (p == nullptr) return false;
    out = reinterpret_cast<Fn>(p);
    return true;
#endif
}

void closeNativeLibrary(void* handle) noexcept {
    if (handle == nullptr) return;
#ifdef Q_OS_WIN
    FreeLibrary(reinterpret_cast<HMODULE>(handle));
#else
    dlclose(handle);
#endif
}

void* openNativeLibrary(const QString& fullPath) {
#ifdef Q_OS_WIN
    const QString nativePath = QDir::toNativeSeparators(fullPath);
    const std::wstring wide = nativePath.toStdWString();
    // 优先使用 DLL 所在目录 + 系统默认目录解析 FFmpeg 兄弟 DLL（avcodec-*.dll 等），
    // 确保独立插件目录中的 miaopic_video.dll 无需污染进程 PATH 即可可靠加载。
    HMODULE hmod = LoadLibraryExW(
        wide.c_str(), nullptr, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS);
    if (hmod == nullptr) {
        hmod = LoadLibraryExW(wide.c_str(), nullptr, LOAD_WITH_ALTERED_SEARCH_PATH);
    }
    if (hmod == nullptr) {
        hmod = LoadLibraryW(wide.c_str());
    }
    return reinterpret_cast<void*>(hmod);
#else
    const QByteArray utf8 = fullPath.toUtf8();
    return dlopen(utf8.constData(), RTLD_NOW | RTLD_LOCAL);
#endif
}

bool resolveFullApi(void* handle, MiaoVideoRuntimeApi& api, uint32_t& outAbiVersion) {
    outAbiVersion = 0;
    if (!resolveSym(handle, "miaopic_video_abi_version", api.abi_version)) return false;
    if (api.abi_version == nullptr) return false;
    const uint32_t abi = api.abi_version();
    if (abi < 2u) return false;

    const bool coreOk =
        resolveSym(handle, "miaopic_video_probe", api.probe) &&
        resolveSym(handle, "miaopic_video_extract_frame_rgba", api.extract_frame_rgba) &&
        resolveSym(handle, "miaopic_video_free_buffer", api.free_buffer) &&
        resolveSym(handle, "miaopic_video_player_create", api.player_create) &&
        resolveSym(handle, "miaopic_video_player_destroy", api.player_destroy) &&
        resolveSym(handle, "miaopic_video_player_open", api.player_open) &&
        resolveSym(handle, "miaopic_video_player_close", api.player_close) &&
        resolveSym(handle, "miaopic_video_player_play", api.player_play) &&
        resolveSym(handle, "miaopic_video_player_pause", api.player_pause) &&
        resolveSym(handle, "miaopic_video_player_toggle_play", api.player_toggle_play) &&
        resolveSym(handle, "miaopic_video_player_set_speed", api.player_set_speed) &&
        resolveSym(handle, "miaopic_video_player_set_volume", api.player_set_volume) &&
        resolveSym(handle, "miaopic_video_player_set_muted", api.player_set_muted) &&
        resolveSym(handle, "miaopic_video_player_set_loop", api.player_set_loop) &&
        resolveSym(handle, "miaopic_video_player_begin_scrub", api.player_begin_scrub) &&
        resolveSym(handle, "miaopic_video_player_scrub_to_ms", api.player_scrub_to_ms) &&
        resolveSym(handle, "miaopic_video_player_end_scrub", api.player_end_scrub) &&
        resolveSym(handle, "miaopic_video_player_seek_accurate_ms", api.player_seek_accurate_ms) &&
        resolveSym(handle, "miaopic_video_player_step_forward", api.player_step_forward) &&
        resolveSym(handle, "miaopic_video_player_step_backward", api.player_step_backward) &&
        resolveSym(handle, "miaopic_video_convert_frame_to_rgba8", api.convert_frame_to_rgba8);
    if (!coreOk) return false;

    outAbiVersion = abi;
    if (abi >= 3u) {
        resolveSym(handle, "miaopic_video_player_get_hdr_metadata", api.player_get_hdr_metadata);
        resolveSym(handle, "miaopic_video_convert_frame_to_rgba16f", api.convert_frame_to_rgba16f);
    }
    return true;
}

void appendUniquePath(QStringList& list, const QString& path) {
    if (path.isEmpty()) return;
    const QString cleaned = QDir::cleanPath(path);
    if (!list.contains(cleaned, Qt::CaseInsensitive)) {
        list.append(cleaned);
    }
}

}  // namespace

LoadedVideoRuntime::~LoadedVideoRuntime() {
    closeNativeLibrary(nativeHandle);
    nativeHandle = nullptr;
}

VideoRuntimeLoader& VideoRuntimeLoader::instance() {
    static VideoRuntimeLoader s_instance;
    return s_instance;
}

VideoRuntimeLoader::VideoRuntimeLoader(QObject* parent) : QObject(parent) {}

VideoRuntimeLoader::~VideoRuntimeLoader() {
    std::lock_guard<std::recursive_mutex> lk(m_mu);
    m_runtime.reset();
}

QStringList VideoRuntimeLoader::candidateLibraryPathsLocked() const {
    const QString dllName = videoDllFileName();
    QStringList out;

    if (!m_configuredPluginDir.isEmpty()) {
        const QFileInfo fi(m_configuredPluginDir);
        if (fi.isFile()) {
            appendUniquePath(out, fi.absoluteFilePath());
        } else {
            appendUniquePath(out, QDir(m_configuredPluginDir).filePath(dllName));
        }
    }

    if (!m_allowFallbackSearch) {
        return out;
    }

    if (const QString envDll = qEnvironmentVariable("MIAOPIC_VIDEO_DLL").trimmed();
        !envDll.isEmpty()) {
        const QFileInfo fi(envDll);
        if (fi.isFile()) {
            appendUniquePath(out, fi.absoluteFilePath());
        } else if (fi.isDir()) {
            appendUniquePath(out, QDir(envDll).filePath(dllName));
        }
    }

    const QString pluginId = QLatin1String(kVideoEnginePluginId);
    if (const QString envPlugins = qEnvironmentVariable("MIAOPIC_PLUGINS_DIR").trimmed();
        !envPlugins.isEmpty()) {
        appendUniquePath(out, QDir(envPlugins).filePath(pluginId + QLatin1Char('/') + dllName));
    }

    if (!QStandardPaths::isTestModeEnabled()) {
        if (const QString appData =
                QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation);
            !appData.isEmpty()) {
            appendUniquePath(
                out, QDir(appData).filePath(QStringLiteral("plugins/%1/%2").arg(pluginId, dllName)));
        }
    }

    const QString appDir = QCoreApplication::applicationDirPath();
    if (!appDir.isEmpty()) {
        appendUniquePath(out, QDir(appDir).filePath(dllName));
        QDir parentDir(appDir);
        if (parentDir.cdUp()) {
            appendUniquePath(out, parentDir.filePath(dllName));
        }
    }

    return out;
}

std::shared_ptr<LoadedVideoRuntime> VideoRuntimeLoader::tryLoadLocked() const {
    const QStringList candidates = candidateLibraryPathsLocked();
    for (const QString& cand : candidates) {
        if (!QFileInfo::exists(cand) || !QFileInfo(cand).isFile()) continue;
        void* handle = openNativeLibrary(cand);
        if (handle == nullptr) continue;

        auto rt = std::make_shared<LoadedVideoRuntime>();
        rt->nativeHandle = handle;
        rt->libraryPath = QDir::cleanPath(cand);
        if (!resolveFullApi(handle, rt->api, rt->abiVersion)) {
            // rt 析构会自动关闭 nativeHandle
            continue;
        }
        return rt;
    }
    return nullptr;
}

void VideoRuntimeLoader::syncRustRuntime(const QString& pluginDir, bool enabled) const {
    const QByteArray dirUtf8 =
        pluginDir.isEmpty() ? QByteArray() : QDir::toNativeSeparators(pluginDir).toUtf8();
    MiaoFfiResult raw = miaopic_media_configure_video_runtime(
        dirUtf8.isEmpty() ? nullptr : dirUtf8.constData(), enabled);
    miaopic_ffi_result_free(raw);
}

bool VideoRuntimeLoader::isAvailable() {
    return acquireRuntime() != nullptr;
}

QString VideoRuntimeLoader::loadedLibraryPath() const {
    std::lock_guard<std::recursive_mutex> lk(m_mu);
    return m_runtime ? m_runtime->libraryPath : QString();
}

uint32_t VideoRuntimeLoader::runtimeAbiVersion() const {
    std::lock_guard<std::recursive_mutex> lk(m_mu);
    return m_runtime ? m_runtime->abiVersion : 0u;
}

bool VideoRuntimeLoader::hdrVideoSupported() const {
    std::lock_guard<std::recursive_mutex> lk(m_mu);
    return m_runtime != nullptr && m_runtime->abiVersion >= 3u &&
           m_runtime->api.convert_frame_to_rgba16f != nullptr;
}

std::shared_ptr<LoadedVideoRuntime> VideoRuntimeLoader::acquireRuntime() {
    std::lock_guard<std::recursive_mutex> lk(m_mu);
    if (m_explicitlyDisabled) return nullptr;
    if (m_runtime) return m_runtime;
    if (m_attemptedLazy) return nullptr;
    m_attemptedLazy = true;
    m_runtime = tryLoadLocked();
    return m_runtime;
}

bool VideoRuntimeLoader::configureFromPluginDir(const QString& pluginDir, bool enabled) {
    const QString cleanDir = pluginDir.trimmed().isEmpty() ? QString() : QDir::cleanPath(pluginDir);

    bool wasAvailable = false;
    bool needReload = false;
    {
        std::lock_guard<std::recursive_mutex> lk(m_mu);
        wasAvailable = (m_runtime != nullptr);
        if (!enabled) {
            needReload = true;
        } else if (m_explicitlyDisabled || m_configuredPluginDir != cleanDir || !m_runtime) {
            needReload = true;
        }
    }

    if (!enabled) {
        emit aboutToUnload();
        {
            std::lock_guard<std::recursive_mutex> lk(m_mu);
            m_explicitlyDisabled = true;
            m_configuredPluginDir = cleanDir;
            m_runtime.reset();
            m_attemptedLazy = false;
        }
        syncRustRuntime(QString(), false);
        if (wasAvailable) {
            emit availabilityChanged();
        }
        return false;
    }

    if (!needReload) {
        syncRustRuntime(cleanDir, true);
        return true;
    }

    // 若路径切换或此前已有加载实例，先通知活跃播放器安全断开再卸载旧库，确保 Windows 句柄零泄漏
    if (wasAvailable) {
        emit aboutToUnload();
    }

    bool nowAvailable = false;
    {
        std::lock_guard<std::recursive_mutex> lk(m_mu);
        m_explicitlyDisabled = false;
        m_configuredPluginDir = cleanDir;
        m_runtime.reset();
        m_attemptedLazy = true;
        m_runtime = tryLoadLocked();
        nowAvailable = (m_runtime != nullptr);
    }

    syncRustRuntime(cleanDir, true);

    if (nowAvailable != wasAvailable || nowAvailable) {
        emit availabilityChanged();
    }
    return nowAvailable;
}

void VideoRuntimeLoader::unload() {
    bool wasAvailable = false;
    {
        std::lock_guard<std::recursive_mutex> lk(m_mu);
        wasAvailable = (m_runtime != nullptr);
        // 锁定 attemptedLazy 并清空已配置插件目录，防止卸载信号回调中的 isAvailable() 探针立即触发重加载并重新占用 DLL 文件锁
        m_attemptedLazy = true;
        m_configuredPluginDir.clear();
    }

    emit aboutToUnload();

    {
        std::lock_guard<std::recursive_mutex> lk(m_mu);
        m_runtime.reset();
    }

    miaopic_media_unload_video_runtime();

    if (wasAvailable) {
        emit availabilityChanged();
    }
}

void VideoRuntimeLoader::setAllowFallbackSearch(bool allow) {
    std::lock_guard<std::recursive_mutex> lk(m_mu);
    if (m_allowFallbackSearch == allow) return;
    m_allowFallbackSearch = allow;
    m_attemptedLazy = false;
}

bool VideoRuntimeLoader::probeVideo(const QString& filePath, MiaoVideoProbeInfo* outInfo) {
    if (outInfo == nullptr) return false;
    auto rt = acquireRuntime();
    if (!rt || rt->api.probe == nullptr) return false;
    const QByteArray utf8 = QDir::toNativeSeparators(filePath).toUtf8();
    return rt->api.probe(utf8.constData(), outInfo) == 0;
}

bool VideoRuntimeLoader::extractFrameRgba(const QString& filePath, int64_t targetMs,
                                          uint32_t maxEdge, MiaoVideoProbeInfo* outInfo,
                                          QImage& outImage) {
    outImage = QImage();
    auto rt = acquireRuntime();
    if (!rt || rt->api.extract_frame_rgba == nullptr || rt->api.free_buffer == nullptr) {
        return false;
    }
    const QByteArray utf8 = QDir::toNativeSeparators(filePath).toUtf8();
    uint8_t* rgba = nullptr;
    uint32_t outW = 0;
    uint32_t outH = 0;
    size_t outLen = 0;
    const int32_t rc = rt->api.extract_frame_rgba(utf8.constData(), targetMs, maxEdge, outInfo,
                                                  &rgba, &outW, &outH, &outLen);
    if (rc != 0 || rgba == nullptr || outW == 0 || outH == 0 ||
        outLen < static_cast<size_t>(outW) * outH * 4u) {
        if (rgba != nullptr) rt->api.free_buffer(rgba);
        return false;
    }
    QImage img(static_cast<int>(outW), static_cast<int>(outH), QImage::Format_RGBA8888);
    if (!img.isNull()) {
        const size_t rowBytes = static_cast<size_t>(outW) * 4u;
        for (uint32_t y = 0; y < outH; ++y) {
            std::memcpy(img.scanLine(static_cast<int>(y)),
                        rgba + static_cast<size_t>(y) * rowBytes, rowBytes);
        }
    }
    rt->api.free_buffer(rgba);
    outImage = std::move(img);
    return !outImage.isNull();
}

bool VideoRuntimeLoader::convertFrameToRgba8(const std::shared_ptr<LoadedVideoRuntime>& runtime,
                                             const VideoFrameBuffer& frame, bool mirrorX,
                                             bool mirrorY, int userRotationDeg, QImage& outImage) {
    outImage = QImage();
    if (!runtime || runtime->api.convert_frame_to_rgba8 == nullptr ||
        runtime->api.free_buffer == nullptr) {
        return false;
    }
    const MiaoVideoFrameView view = frame.toView();
    uint8_t* rgba = nullptr;
    uint32_t outW = 0;
    uint32_t outH = 0;
    size_t outLen = 0;
    const int32_t rc = runtime->api.convert_frame_to_rgba8(
        &view, mirrorX ? 1u : 0u, mirrorY ? 1u : 0u, userRotationDeg, &rgba, &outW, &outH, &outLen);
    if (rc != 0 || rgba == nullptr || outW == 0 || outH == 0 ||
        outLen < static_cast<size_t>(outW) * outH * 4u) {
        if (rgba != nullptr) runtime->api.free_buffer(rgba);
        return false;
    }
    QImage img(static_cast<int>(outW), static_cast<int>(outH), QImage::Format_RGBA8888);
    if (!img.isNull()) {
        const size_t rowBytes = static_cast<size_t>(outW) * 4u;
        for (uint32_t y = 0; y < outH; ++y) {
            std::memcpy(img.scanLine(static_cast<int>(y)),
                        rgba + static_cast<size_t>(y) * rowBytes, rowBytes);
        }
    }
    runtime->api.free_buffer(rgba);
    outImage = std::move(img);
    return !outImage.isNull();
}

bool VideoRuntimeLoader::getPlayerHdrMetadata(const std::shared_ptr<LoadedVideoRuntime>& runtime,
                                              MiaoVideoPlayer* player,
                                              MiaoVideoHdrMetadata* outHdr) {
    if (!runtime || player == nullptr || outHdr == nullptr) {
        return false;
    }
    if (runtime->abiVersion < 3u || runtime->api.player_get_hdr_metadata == nullptr) {
        return false;
    }
    return runtime->api.player_get_hdr_metadata(player, outHdr) == 0;
}

bool VideoRuntimeLoader::convertFrameToRgba16f(const std::shared_ptr<LoadedVideoRuntime>& runtime,
                                               const VideoFrameBuffer& frame, bool mirrorX,
                                               bool mirrorY, int userRotationDeg,
                                               std::vector<uint16_t>& outRgba16f, uint32_t& outW,
                                               uint32_t& outH, float& outPeakNits) {
    outRgba16f.clear();
    outW = 0;
    outH = 0;
    outPeakNits = 203.0f;
    if (!runtime || runtime->abiVersion < 3u || runtime->api.convert_frame_to_rgba16f == nullptr ||
        runtime->api.free_buffer == nullptr) {
        return false;
    }
    const MiaoVideoFrameView view = frame.toView();
    uint16_t* rawPtr = nullptr;
    uint32_t w = 0;
    uint32_t h = 0;
    size_t byteLen = 0;
    float peakNits = 203.0f;
    const int32_t rc = runtime->api.convert_frame_to_rgba16f(
        &view, mirrorX ? 1u : 0u, mirrorY ? 1u : 0u, userRotationDeg, &rawPtr, &w, &h, &byteLen,
        &peakNits);
    const size_t expectedHalfCount = static_cast<size_t>(w) * static_cast<size_t>(h) * 4u;
    const size_t expectedBytes = expectedHalfCount * sizeof(uint16_t);
    if (rc != 0 || rawPtr == nullptr || w == 0 || h == 0 || byteLen < expectedBytes) {
        if (rawPtr != nullptr) {
            runtime->api.free_buffer(reinterpret_cast<uint8_t*>(rawPtr));
        }
        return false;
    }
    outRgba16f.resize(expectedHalfCount);
    std::memcpy(outRgba16f.data(), rawPtr, expectedBytes);
    runtime->api.free_buffer(reinterpret_cast<uint8_t*>(rawPtr));
    outW = w;
    outH = h;
    outPeakNits = peakNits;
    return true;
}

}  // namespace miaopic
