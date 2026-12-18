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

/// 启动时扫描并注册内置更纱黑体 UI 简体中文（Sarasa UI SC，静态 TTF），
/// 配合 Qt Quick 灰度距离场光栅化（QSG_DISTANCEFIELD_ANTIALIASING=gray + PreferNoHinting），
/// 在 100%/125%/150%/200% DPI 下消除彩边、锯齿、重影与细笔划残缺。
class FontLoader final {
public:
    static FontLoadSummary installApplicationFonts(QGuiApplication& app,
                                                   const QString& customFontsDir = QString());

    [[nodiscard]] static QString resolveFontsDir(const QString& customFontsDir = QString());
};

}  // namespace miaopic
