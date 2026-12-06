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
/// 统一设置应用默认字体族、PreferVerticalHinting 与 wght 连续字重轴，
/// 配合 Qt FreeType + NativeTextRendering 彻底解决高分屏发虚与 ClearType 彩边。
class FontLoader final {
public:
    static FontLoadSummary installApplicationFonts(QGuiApplication& app,
                                                   const QString& customFontsDir = QString());

    [[nodiscard]] static QString resolveFontsDir(const QString& customFontsDir = QString());
};

}  // namespace miaopic
