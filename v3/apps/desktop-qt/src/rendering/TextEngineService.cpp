#include "rendering/TextEngineService.h"

#include <QByteArray>
#include <QCoreApplication>
#include <QDir>
#include <QJsonDocument>
#include <QJsonObject>

#include <algorithm>
#include <utility>

namespace miaopic {

TextLayoutBuffer::~TextLayoutBuffer() {
    reset();
}

TextLayoutBuffer::TextLayoutBuffer(TextLayoutBuffer&& other) noexcept : m_raw(other.m_raw) {
    other.m_raw.vertices_ptr = nullptr;
    other.m_raw.vertices_len = 0;
}

TextLayoutBuffer& TextLayoutBuffer::operator=(TextLayoutBuffer&& other) noexcept {
    if (this != &other) {
        reset();
        m_raw = other.m_raw;
        other.m_raw.vertices_ptr = nullptr;
        other.m_raw.vertices_len = 0;
    }
    return *this;
}

void TextLayoutBuffer::reset() noexcept {
    if (m_raw.vertices_ptr != nullptr && m_raw.vertices_len > 0) {
        miaopic_text_layout_free(m_raw);
    }
    m_raw.vertices_ptr = nullptr;
    m_raw.vertices_len = 0;
}

TextEngineService* TextEngineService::s_instance = nullptr;

TextEngineService::TextEngineService(QObject* parent) : QObject(parent) {}

TextEngineService::~TextEngineService() {
    shutdown();
}

bool TextEngineService::initialize(const QString& fontsDir, float initialDpr) {
    shutdown();
    const QString resolvedDir = fontsDir.isEmpty() ? resolveDefaultFontsDir() : fontsDir;
    const QByteArray dirUtf8 = resolvedDir.toUtf8();
    const char* dirPtr = dirUtf8.isEmpty() ? nullptr : dirUtf8.constData();

    MiaoTextEngineHandle* rawHandle = nullptr;
    const MiaoFfiResult res = miaopic_text_engine_create(dirPtr, initialDpr, &rawHandle);
    const bool ok = (res.code == MiaoFfiErrorCode_Ok && rawHandle != nullptr);
    miaopic_ffi_result_free(res);
    if (!ok) {
        return false;
    }

    m_handle = rawHandle;
    refreshInfo();
    return true;
}

void TextEngineService::shutdown() {
    if (m_handle != nullptr) {
        const MiaoFfiResult res = miaopic_text_engine_destroy(m_handle);
        miaopic_ffi_result_free(res);
        m_handle = nullptr;
    }
}

void TextEngineService::setGlobalPreset(int preset) {
    const int clamped = std::clamp(preset, 0, 2);
    if (m_globalPreset == clamped) {
        return;
    }
    m_globalPreset = clamped;
    emit renderPresetChanged();
}

void TextEngineService::setGlobalDarkTheme(bool dark) {
    if (m_globalDarkTheme == dark) {
        return;
    }
    m_globalDarkTheme = dark;
    emit darkThemeChanged();
}

TextLayoutBuffer TextEngineService::layoutText(const QString& text, float logicalFontSize,
                                               uint16_t baseWeight, float maxLogicalWidth,
                                               bool enableLigatures, bool isDarkTheme,
                                               uint8_t preset, float dpr, float originXLogical,
                                               float originYLogical, uint32_t maxLines,
                                               bool elideRight) const {
    if (m_handle == nullptr) {
        return {};
    }
    const QByteArray utf8 = text.toUtf8();
    MiaoFfiTextLayoutRequest req{};
    req.text = utf8.constData();
    req.logical_font_size = logicalFontSize;
    req.base_weight = baseWeight;
    req.max_logical_width = maxLogicalWidth;
    req.enable_ligatures = enableLigatures;
    req.is_dark_theme = isDarkTheme;
    req.preset = preset;
    req.dpr = dpr;
    req.origin_x_logical = originXLogical;
    req.origin_y_logical = originYLogical;
    req.max_lines = maxLines;
    req.elide_right = elideRight;

    return TextLayoutBuffer(miaopic_text_layout(m_handle, req));
}

bool TextEngineService::consumeAtlasUpdates(bool forceFullUpload,
                                            MiaoFfiAtlasUploadCallback callback,
                                            void* userData) const {
    if (m_handle == nullptr || callback == nullptr) {
        return false;
    }
    const MiaoFfiResult res =
        miaopic_text_consume_atlas_updates(m_handle, forceFullUpload, callback, userData);
    const bool ok = (res.code == MiaoFfiErrorCode_Ok);
    miaopic_ffi_result_free(res);
    return ok;
}

QString TextEngineService::resolveDefaultFontsDir() {
    QDir probe(QCoreApplication::applicationDirPath());
    for (int depth = 0; depth < 7; ++depth) {
        const QString direct = probe.filePath(QStringLiteral("assets/fonts"));
        if (QDir(direct).exists()) {
            return direct;
        }
        const QString nested = probe.filePath(QStringLiteral("v2-qt/assets/fonts"));
        if (QDir(nested).exists()) {
            return nested;
        }
        if (!probe.cdUp()) {
            break;
        }
    }
    return {};
}

void TextEngineService::refreshInfo() {
    if (m_handle == nullptr) {
        return;
    }
    const MiaoFfiResult res = miaopic_text_engine_info(m_handle);
    if (res.code == MiaoFfiErrorCode_Ok && res.payload_json != nullptr) {
        const QJsonDocument doc = QJsonDocument::fromJson(QByteArray(res.payload_json));
        if (doc.isObject()) {
            const QJsonObject obj = doc.object();
            m_monoFamily = obj.value(QStringLiteral("monoFamily")).toString();
            m_cjkFamily = obj.value(QStringLiteral("cjkFamily")).toString();
            m_usingBundledMono = obj.value(QStringLiteral("usingBundledMono")).toBool();
            m_usingBundledCjk = obj.value(QStringLiteral("usingBundledCjk")).toBool();
            m_atlasSize = static_cast<uint32_t>(obj.value(QStringLiteral("atlasSize")).toInt());
        }
    }
    miaopic_ffi_result_free(res);
}

}  // namespace miaopic
