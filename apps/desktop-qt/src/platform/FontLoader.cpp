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
        // 仅加载 UI 实际使用的核心字重（Regular + SemiBold，与发版打包一致），
        // 避免开发目录存在全套 10 个 24MB 未裁剪 TTF 时被 GDI/DirectWrite 双份常驻吃掉 ~380MB 内存。
        const QStringList coreFaces = {
            QStringLiteral("SarasaUiSC-Regular.ttf"),
            QStringLiteral("SarasaUiSC-SemiBold.ttf"),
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

        for (const QString& fileName : coreFaces) {
            tryLoadFile(fileName);
        }
        // 兜底：仅当上述核心字重均缺失时，才加载目录下首个 Sarasa UI SC 变体
        if (loadedFiles.isEmpty()) {
            for (const QString& fileName :
                 dir.entryList({QStringLiteral("SarasaUiSC-*.ttf")}, QDir::Files, QDir::Name)) {
                tryLoadFile(fileName);
                if (!loadedFiles.isEmpty()) break;
            }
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
    defaultFont.setHintingPreference(QFont::PreferNoHinting);
    defaultFont.setStyleStrategy(QFont::NoSubpixelAntialias);
    app.setFont(defaultFont);
    return summary;
}

}  // namespace miaopic
