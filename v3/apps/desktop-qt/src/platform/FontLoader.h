#pragma once

#include <QGuiApplication>
#include <QString>
#include <QStringList>

namespace miaopic {

/// 启动期字体加载结果摘要。
struct FontLoadSummary {
    QString uiFamily;
    QString monoFamily;
    QStringList bundledFamilies;
};

/// 启动时扫描并注册内置字体（Inter / MiSans / JetBrains Mono），
/// 统一设置应用默认字体族与回退链，杜绝 Windows 高分屏回退到模糊点阵字体。
class FontLoader final {
public:
    static FontLoadSummary installApplicationFonts(QGuiApplication& app,
                                                   const QString& customFontsDir = QString());

    [[nodiscard]] static QString resolveFontsDir(const QString& customFontsDir = QString());
};

}  // namespace miaopic
