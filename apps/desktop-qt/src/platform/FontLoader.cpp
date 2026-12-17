#include "platform/FontLoader.h"

#include <QCoreApplication>
#include <QDir>
#include <QFileInfo>
#include <QFont>
#include <QFontDatabase>

namespace miaopic {

namespace {

constexpr const char* kPrimarySarasaFamily = "Sarasa UI SC";

QString pickFirstAvailable(const QStringList& candidates) {
    const QStringList installed = QFontDatabase::families();
    for (const QString& candidate : candidates) {
        for (const QString& fam : installed) {
            if (fam.compare(candidate, Qt::CaseInsensitive) == 0) return fam;
        }
    }
    return candidates.last();
}

QString resolveSarasaDir(const QString& fontsDir) {
    if (fontsDir.isEmpty()) return {};
    const QDir base(fontsDir);
    if (const QString sub = base.filePath(QStringLiteral("Sarasa UI")); QDir(sub).exists()) {
        return QDir(sub).absolutePath();
    }
    return base.absolutePath();
}

}  // namespace

QString FontLoader::resolveFontsDir(const QString& customFontsDir) {
    if (!customFontsDir.isEmpty() && QDir(customFontsDir).exists()) {
        return QDir(customFontsDir).absolutePath();
    }
    if (const QString envDir = qEnvironmentVariable("MIAOPIC_FONTS_DIR");
        !envDir.isEmpty() && QDir(envDir).exists()) {
        return QDir(envDir).absolutePath();
    }
    QDir probe(QCoreApplication::applicationDirPath());
    for (int depth = 0; depth < 7; ++depth) {
        for (const char* sub : {"assets/fonts", "v3/assets/fonts"}) {
            if (const QString c = probe.filePath(QLatin1String(sub)); QDir(c).exists()) {
                return QDir(c).absolutePath();
            }
        }
        if (!probe.cdUp()) break;
    }
    return {};
}

FontLoadSummary FontLoader::installApplicationFonts(QGuiApplication& app,
                                                    const QString& customFontsDir) {
    FontLoadSummary summary;
    QString bundledFamily;

    const QString fontsDir = resolveFontsDir(customFontsDir);
    const QString sarasaDirPath = resolveSarasaDir(fontsDir);

    if (!sarasaDirPath.isEmpty()) {
        const QDir dir(sarasaDirPath);
        // 优先按 UI 核心字重顺序注册静态全提示 Sarasa UI SC 字体家族
        const QStringList orderedFaces = {
            QStringLiteral("SarasaUiSC-Regular.ttf"),
            QStringLiteral("SarasaUiSC-SemiBold.ttf"),
            QStringLiteral("SarasaUiSC-Bold.ttf"),
            QStringLiteral("SarasaUiSC-Light.ttf"),
            QStringLiteral("SarasaUiSC-ExtraLight.ttf"),
            QStringLiteral("SarasaUiSC-Italic.ttf"),
            QStringLiteral("SarasaUiSC-SemiBoldItalic.ttf"),
            QStringLiteral("SarasaUiSC-BoldItalic.ttf"),
            QStringLiteral("SarasaUiSC-LightItalic.ttf"),
            QStringLiteral("SarasaUiSC-ExtraLightItalic.ttf"),
        };

        QStringList loadedFiles;
        auto tryLoadFile = [&](const QString& fileName) {
            if (loadedFiles.contains(fileName, Qt::CaseInsensitive)) return;
            const QString absPath = dir.filePath(fileName);
            if (!QFileInfo::exists(absPath)) return;
            const int fontId = QFontDatabase::addApplicationFont(absPath);
            if (fontId < 0) return;
            loadedFiles.append(fileName);
            const QStringList fams = QFontDatabase::applicationFontFamilies(fontId);
            for (const QString& fam : fams) {
                if (!summary.bundledFamilies.contains(fam)) summary.bundledFamilies.append(fam);
                if (bundledFamily.isEmpty() &&
                    fam.compare(QLatin1String(kPrimarySarasaFamily), Qt::CaseInsensitive) == 0) {
                    bundledFamily = fam;
                }
            }
        };

        for (const QString& fileName : orderedFaces) {
            tryLoadFile(fileName);
        }
        // 兜底：加载目录下其余 Sarasa UI SC 变体
        for (const QString& fileName :
             dir.entryList({QStringLiteral("SarasaUiSC-*.ttf")}, QDir::Files, QDir::Name)) {
            tryLoadFile(fileName);
        }

        if (bundledFamily.isEmpty() && !summary.bundledFamilies.isEmpty()) {
            bundledFamily = summary.bundledFamilies.first();
        }
        if (!bundledFamily.isEmpty() && !loadedFiles.isEmpty()) {
            summary.usingBundledPrimary = true;
            summary.bundledFileName = loadedFiles.first();
        }
    }

    QStringList uiCandidates{
        !bundledFamily.isEmpty() ? bundledFamily : QString::fromLatin1(kPrimarySarasaFamily),
        QStringLiteral("Microsoft YaHei UI"),
        QStringLiteral("Segoe UI"),
        QStringLiteral("Segoe UI Symbol"),
    };
    uiCandidates.removeDuplicates();
    summary.uiFamily = pickFirstAvailable(uiCandidates);
    summary.monoFamily = summary.uiFamily;

    QFont defaultFont;
    defaultFont.setFamilies(uiCandidates);
    defaultFont.setPixelSize(14);
    defaultFont.setWeight(QFont::Normal);
    defaultFont.setHintingPreference(QFont::PreferDefaultHinting);
    defaultFont.setStyleStrategy(QFont::NoSubpixelAntialias);
    app.setFont(defaultFont);
    return summary;
}

}  // namespace miaopic
