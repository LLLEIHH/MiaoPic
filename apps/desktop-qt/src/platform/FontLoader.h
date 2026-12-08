#pragma once

#include <QGuiApplication>
#include <QString>
#include <QStringList>

namespace miaopic {

/// 启动期字体加载结果摘要。
struct FontLoadSummary {
    QString uiFamily;
    QString monoFamily;
    QString bundledFileName;
    bool usingBundledPrimary = false;
    QStringList bundledFamilies;
};

/// 启动时扫描并注册内置思源黑体可变字体（Noto Sans SC VF，SIL OFL 1.1），
/// 统一设置应用默认字体族、PreferNoHinting、NoSubpixelAntialias 与 wght 连续字重轴，
/// 配合 Qt FreeType 与 CrispTextItem 类 macOS 线性光 R8 图集彻底解决笔画粗细不一、残缺与彩边。
class FontLoader final {
public:
    static FontLoadSummary installApplicationFonts(QGuiApplication& app,
                                                   const QString& customFontsDir = QString());

    [[nodiscard]] static QString resolveFontsDir(const QString& customFontsDir = QString());
};

}  // namespace miaopic
