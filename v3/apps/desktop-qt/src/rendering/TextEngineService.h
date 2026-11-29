#pragma once

#include <QObject>
#include <QString>

#include <cstdint>

#include "miaopic_ffi.h"

namespace miaopic {

/// RAII 包装一次文本排版产出的零拷贝顶点缓冲（析构自动释放 Rust 内存）。
class TextLayoutBuffer final {
public:
    TextLayoutBuffer() = default;
    explicit TextLayoutBuffer(MiaoFfiTextLayoutResult raw) noexcept : m_raw(raw) {}
    ~TextLayoutBuffer();

    TextLayoutBuffer(const TextLayoutBuffer&) = delete;
    TextLayoutBuffer& operator=(const TextLayoutBuffer&) = delete;

    TextLayoutBuffer(TextLayoutBuffer&& other) noexcept;
    TextLayoutBuffer& operator=(TextLayoutBuffer&& other) noexcept;

    [[nodiscard]] bool isOk() const noexcept { return m_raw.code == MiaoFfiErrorCode_Ok; }
    [[nodiscard]] float logicalWidth() const noexcept { return m_raw.logical_width; }
    [[nodiscard]] float logicalHeight() const noexcept { return m_raw.logical_height; }
    [[nodiscard]] float gammaScale() const noexcept { return m_raw.gamma_scale; }
    [[nodiscard]] uint64_t atlasGeneration() const noexcept { return m_raw.atlas_generation; }
    [[nodiscard]] const MiaoFfiGlyphVertex* vertices() const noexcept { return m_raw.vertices_ptr; }
    [[nodiscard]] size_t vertexCount() const noexcept { return m_raw.vertices_len; }

private:
    void reset() noexcept;

    MiaoFfiTextLayoutResult m_raw{
        MiaoFfiErrorCode_Unknown, 0.0f, 0.0f, 1.0f, 0, nullptr, 0,
    };
};

/// 进程级双可变字体引擎服务（管理 Rust `MiaoTextEngineHandle` 生命周期与全局渲染预设）。
class TextEngineService final : public QObject {
    Q_OBJECT

public:
    explicit TextEngineService(QObject* parent = nullptr);
    ~TextEngineService() override;

    TextEngineService(const TextEngineService&) = delete;
    TextEngineService& operator=(const TextEngineService&) = delete;

    static TextEngineService* instance() noexcept { return s_instance; }
    static void setInstance(TextEngineService* svc) noexcept { s_instance = svc; }

    /// 初始化双 VF 引擎（`fontsDir` 为空时自动探测 `v2-qt/assets/fonts` 并安全回退系统字体）。
    bool initialize(const QString& fontsDir = QString(), float initialDpr = 1.5f);
    void shutdown();

    [[nodiscard]] bool isReady() const noexcept { return m_handle != nullptr; }
    [[nodiscard]] int globalPreset() const noexcept { return m_globalPreset; }
    void setGlobalPreset(int preset);
    [[nodiscard]] bool globalDarkTheme() const noexcept { return m_globalDarkTheme; }
    void setGlobalDarkTheme(bool dark);

    [[nodiscard]] QString monoFamily() const { return m_monoFamily; }
    [[nodiscard]] QString cjkFamily() const { return m_cjkFamily; }
    [[nodiscard]] bool usingBundledMono() const noexcept { return m_usingBundledMono; }
    [[nodiscard]] bool usingBundledCjk() const noexcept { return m_usingBundledCjk; }
    [[nodiscard]] uint32_t atlasSize() const noexcept { return m_atlasSize; }

    /// 执行中英混排布局与按需光栅化，返回 RAII 零拷贝顶点缓冲。
    TextLayoutBuffer layoutText(const QString& text, float logicalFontSize, uint16_t baseWeight,
                                float maxLogicalWidth, bool enableLigatures, bool isDarkTheme,
                                uint8_t preset, float dpr, float originXLogical,
                                float originYLogical, uint32_t maxLines, bool elideRight) const;

    /// 在持锁状态下同步回调交付 R8 图集脏矩形供 GPU 局部上传。
    bool consumeAtlasUpdates(bool forceFullUpload, MiaoFfiAtlasUploadCallback callback,
                             void* userData) const;

signals:
    void renderPresetChanged();
    void darkThemeChanged();

private:
    static QString resolveDefaultFontsDir();
    void refreshInfo();

    MiaoTextEngineHandle* m_handle = nullptr;
    int m_globalPreset = 0;  // 0 = Auto, 1 = Crisp, 2 = Smooth
    bool m_globalDarkTheme = false;
    QString m_monoFamily;
    QString m_cjkFamily;
    bool m_usingBundledMono = false;
    bool m_usingBundledCjk = false;
    uint32_t m_atlasSize = 0;

    static TextEngineService* s_instance;
};

}  // namespace miaopic
