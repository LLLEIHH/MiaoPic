#include "platform/FontLoader.h"

#include <QCoreApplication>
#include <QDir>
#include <QFont>
#include <QFontDatabase>

namespace miaopic {

namespace {

QString pickFirstAvailable(const QStringList& candidates) {
    const QStringList installed = QFontDatabase::families();
    for (const QString& candidate : candidates) {
        for (const QString& fam : installed) {
            if (fam.compare(candidate, Qt::CaseInsensitive) == 0) {
                return fam;
            }
        }
    }
    return candidates.last();
}

}  // namespace

QString FontLoader::resolveFontsDir(const QString& customFontsDir) {
    if (!customFontsDir.isEmpty() && QDir(customFontsDir).exists()) {
        return QDir(customFontsDir).absolutePath();
    }

    const QString envDir = qEnvironmentVariable("MIAOPIC_FONTS_DIR");
    if (!envDir.isEmpty() && QDir(envDir).exists()) {
        return QDir(envDir).absolutePath();
    }

    QDir probe(QCoreApplication::applicationDirPath());
    for (int depth = 0; depth < 7; ++depth) {
        const QString c1 = probe.filePath(QStringLiteral("assets/fonts"));
        if (QDir(c1).exists()) {
            return QDir(c1).absolutePath();
        }
        const QString c2 = probe.filePath(QStringLiteral("v2-qt/assets/fonts"));
        if (QDir(c2).exists()) {
            return QDir(c2).absolutePath();
        }
        if (!probe.cdUp()) {
            break;
        }
    }
    return QString();
}

FontLoadSummary FontLoader::installApplicationFonts(QGuiApplication& app,
                                                    const QString& customFontsDir) {
    FontLoadSummary summary;
    const QString fontsDir = resolveFontsDir(customFontsDir);
    QString bundledMiSans;
    if (!fontsDir.isEmpty()) {
        const QDir dir(fontsDir);
        const QStringList filters = {QStringLiteral("*.ttf"), QStringLiteral("*.otf"),
                                     QStringLiteral("*.ttc")};
        const QStringList files = dir.entryList(filters, QDir::Files);
        for (const QString& file : files) {
            const int fontId = QFontDatabase::addApplicationFont(dir.filePath(file));
            if (fontId >= 0) {
                const QStringList fams = QFontDatabase::applicationFontFamilies(fontId);
                summary.bundledFamilies.append(fams);
                if (file.contains(QStringLiteral("misans"), Qt::CaseInsensitive) &&
                    !fams.isEmpty() && bundledMiSans.isEmpty()) {
                    bundledMiSans = fams.first();
                }
            }
        }
        summary.bundledFamilies.removeDuplicates();
    }

    // 全局统一优先使用内置 MiSans VF（规避回退至 Windows 宋体 SimSun）
    QStringList uiCandidates;
    if (!bundledMiSans.isEmpty()) {
        uiCandidates.append(bundledMiSans);
    }
    uiCandidates.append({
        QStringLiteral("MiSans VF"),
        QStringLiteral("MiSans"),
        QStringLiteral("Microsoft YaHei UI"),
        QStringLiteral("Segoe UI"),
    });

    summary.uiFamily = pickFirstAvailable(uiCandidates);
    summary.monoFamily = summary.uiFamily;

    QFont defaultFont;
    defaultFont.setFamilies(uiCandidates);
    defaultFont.setPixelSize(13);
    defaultFont.setHintingPreference(QFont::PreferVerticalHinting);
    app.setFont(defaultFont);

    return summary;
}

}  // namespace miaopic
