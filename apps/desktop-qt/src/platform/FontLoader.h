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

/// 启动时扫描并注册内置更纱黑体 UI 简体中文（Sarasa UI SC，静态全提示 TTF），
/// 配合 Windows DirectWrite 原生字形光栅化与 PreferDefaultHinting，
/// 提供清晰锐利、字腔通透且不粘连的桌面 UI 排版体验。
class FontLoader final {
public:
    static FontLoadSummary installApplicationFonts(QGuiApplication& app,
                                                   const QString& customFontsDir = QString());

    [[nodiscard]] static QString resolveFontsDir(const QString& customFontsDir = QString());
};

}  // namespace miaopic
