#include "platform/FontLoader.h"

#include <QByteArray>
#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QFont>
#include <QFontDatabase>
#include <QStandardPaths>
#include <QtEndian>

#include <cstdint>
#include <cstring>

namespace miaopic {

namespace {

constexpr const char* kBundledPrivateFamily = "MiaoPic Sans";

uint32_t calcOpenTypeChecksum(const uint8_t* data, size_t len) {
    uint32_t sum = 0;
    size_t i = 0;
    for (; i + 4 <= len; i += 4) sum += qFromBigEndian<uint32_t>(data + i);
    if (i < len) {
        uint8_t tail[4] = {0, 0, 0, 0};
        for (size_t j = 0; i + j < len; ++j) tail[j] = data[i + j];
        sum += qFromBigEndian<uint32_t>(tail);
    }
    return sum;
}

QByteArray toUtf16BeAscii(const char* ascii) {
    QByteArray out;
    for (const char* p = ascii; *p != '\0'; ++p) {
        out.append('\0');
        out.append(*p);
    }
    return out;
}

/// 在内存中将内置 Noto Sans SC VF 的 OpenType `name` 表家族名隔离为 `MiaoPic Sans`（等长原地替换并重算校验和），
/// 避免与本机 Windows `NotoSansSC-VF.ttf` 同名冲突导致字形表错位。
QByteArray isolateBundledNotoFamilyName(QByteArray data) {
    if (data.size() < 12) return data;
    const auto* raw = reinterpret_cast<const uint8_t*>(data.constData());
    const uint16_t numTables = qFromBigEndian<uint16_t>(raw + 4);
    if (data.size() < 12 + static_cast<qsizetype>(numTables) * 16) return data;

    int nameEntryPos = -1;
    uint32_t nameOff = 0, nameLen = 0, headOff = 0, headLen = 0;
    for (uint16_t i = 0; i < numTables; ++i) {
        const int pos = 12 + static_cast<int>(i) * 16;
        const uint32_t off = qFromBigEndian<uint32_t>(raw + pos + 8);
        const uint32_t len = qFromBigEndian<uint32_t>(raw + pos + 12);
        if (std::memcmp(raw + pos, "name", 4) == 0) {
            nameEntryPos = pos;
            nameOff = off;
            nameLen = len;
        } else if (std::memcmp(raw + pos, "head", 4) == 0) {
            headOff = off;
            headLen = len;
        }
    }
    if (nameEntryPos < 0 || nameLen < 6 ||
        static_cast<qsizetype>(nameOff) + static_cast<qsizetype>(nameLen) > data.size()) {
        return data;
    }

    const uint16_t strOff = qFromBigEndian<uint16_t>(raw + nameOff + 4);
    if (strOff >= nameLen) return data;

    const qsizetype storageStart = static_cast<qsizetype>(nameOff) + strOff;
    const qsizetype storageEnd = storageStart + static_cast<qsizetype>(nameLen) - strOff;

    auto replaceInPlace = [&](const QByteArray& from, const QByteArray& to) -> bool {
        if (from.size() != to.size() || from.isEmpty()) return false;
        bool changed = false;
        for (qsizetype pos = storageStart; pos + from.size() <= storageEnd;) {
            const qsizetype hit = data.indexOf(from, pos);
            if (hit < 0 || hit + from.size() > storageEnd) break;
            data.replace(hit, from.size(), to);
            pos = hit + from.size();
            changed = true;
        }
        return changed;
    };

    bool anyChanged = false;
    anyChanged |= replaceInPlace(toUtf16BeAscii("Noto Sans SC"), toUtf16BeAscii(kBundledPrivateFamily));
    anyChanged |= replaceInPlace(toUtf16BeAscii("NotoSansSC"), toUtf16BeAscii("MiaoPicCJK"));
    anyChanged |= replaceInPlace(QByteArrayLiteral("Noto Sans SC"), QByteArrayLiteral("MiaoPic Sans"));
    anyChanged |= replaceInPlace(QByteArrayLiteral("NotoSansSC"), QByteArrayLiteral("MiaoPicCJK"));
    if (!anyChanged) return data;

    auto* mut = reinterpret_cast<uint8_t*>(data.data());
    qToBigEndian<uint32_t>(calcOpenTypeChecksum(mut + nameOff, nameLen), mut + nameEntryPos + 4);
    if (headLen >= 12 &&
        static_cast<qsizetype>(headOff) + static_cast<qsizetype>(headLen) <= data.size()) {
        qToBigEndian<uint32_t>(0u, mut + headOff + 8);
        const uint32_t adj = 0xB1B0AFBAu - calcOpenTypeChecksum(mut, static_cast<size_t>(data.size()));
        qToBigEndian<uint32_t>(adj, mut + headOff + 8);
    }
    return data;
}

QString pickFirstAvailable(const QStringList& candidates) {
    const QStringList installed = QFontDatabase::families();
    for (const QString& candidate : candidates) {
        for (const QString& fam : installed) {
            if (fam.compare(candidate, Qt::CaseInsensitive) == 0) return fam;
        }
    }
    return candidates.last();
}

void cleanupStaleCachedFonts(const QString& cacheDirPath, const QString& keepFileName) {
    QDir cacheDir(cacheDirPath);
    if (!cacheDir.exists()) return;
    for (const QString& entry : cacheDir.entryList(
             {QStringLiteral("MiaoPicSans-VF-*.ttf"), QStringLiteral("MiaoPicSans-VF-*.tmp.*")},
             QDir::Files | QDir::NoSymLinks)) {
        if (entry != keepFileName) QFile::remove(cacheDir.filePath(entry));
    }
}

int loadCachedIsolatedFont(const QString& srcPath) {
    const QFileInfo srcInfo(srcPath);
    if (!srcInfo.exists() || srcInfo.size() <= 0) return -1;

    QString cacheBase = QStandardPaths::writableLocation(QStandardPaths::CacheLocation);
    if (cacheBase.isEmpty()) cacheBase = QDir::tempPath() + QStringLiteral("/miaopic-cache");
    const QString cacheDirPath = QDir(cacheBase).filePath(QStringLiteral("fonts"));
    QDir().mkpath(cacheDirPath);
    const QString cacheFileName = QStringLiteral("MiaoPicSans-VF-%1-%2.ttf")
                                      .arg(srcInfo.size())
                                      .arg(srcInfo.lastModified().toMSecsSinceEpoch());
    const QString cachePath = QDir(cacheDirPath).filePath(cacheFileName);

    if (const QFileInfo cachedInfo(cachePath);
        cachedInfo.exists() && cachedInfo.size() == srcInfo.size()) {
        if (const int id = QFontDatabase::addApplicationFont(cachePath); id >= 0) {
            cleanupStaleCachedFonts(cacheDirPath, cacheFileName);
            return id;
        }
    }

    QFile fontFile(srcPath);
    if (!fontFile.open(QIODevice::ReadOnly)) return -1;
    const QByteArray isolatedBytes = isolateBundledNotoFamilyName(fontFile.readAll());
    if (isolatedBytes.isEmpty()) return -1;

    const QString tmpPath =
        cachePath + QStringLiteral(".tmp.%1").arg(QCoreApplication::applicationPid());
    bool wroteDisk = false;
    {
        QFile out(tmpPath);
        if (out.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
            wroteDisk = (out.write(isolatedBytes) == isolatedBytes.size()) && out.flush();
        }
    }
    if (wroteDisk) {
        if (!QFile::rename(tmpPath, cachePath)) QFile::remove(tmpPath);
        if (QFileInfo(cachePath).size() == isolatedBytes.size()) {
            if (const int id = QFontDatabase::addApplicationFont(cachePath); id >= 0) {
                cleanupStaleCachedFonts(cacheDirPath, cacheFileName);
                return id;
            }
        }
    } else {
        QFile::remove(tmpPath);
    }
    return QFontDatabase::addApplicationFontFromData(isolatedBytes);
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
    QString bundledNoto;

    if (const QString fontsDir = resolveFontsDir(customFontsDir); !fontsDir.isEmpty()) {
        const QDir dir(fontsDir);
        QString chosenFile;
        int bestScore = -1;
        for (const QString& file : dir.entryList({QStringLiteral("*.ttf")}, QDir::Files, QDir::Name)) {
            const QString lower = file.toLower();
            if (!lower.contains(QStringLiteral("noto"))) continue;
            int score = 1 + (lower.contains(QStringLiteral("sc")) ? 10 : 0) +
                        ((lower.contains(QStringLiteral("vf")) ||
                          lower.contains(QStringLiteral("variable")) ||
                          lower.contains(QStringLiteral("wght")))
                             ? 20
                             : 0) +
                        (lower.contains(QStringLiteral("subset")) ? 40 : 0);
            if (score > bestScore) {
                bestScore = score;
                chosenFile = file;
            }
        }

        if (!chosenFile.isEmpty()) {
            const QString srcPath = dir.filePath(chosenFile);
            int fontId = loadCachedIsolatedFont(srcPath);
            if (fontId < 0) fontId = QFontDatabase::addApplicationFont(srcPath);
            if (fontId >= 0) {
                const QStringList fams = QFontDatabase::applicationFontFamilies(fontId);
                summary.bundledFamilies = fams;
                summary.bundledFamilies.removeDuplicates();
                for (const QString& fam : fams) {
                    if (fam.compare(QLatin1String(kBundledPrivateFamily), Qt::CaseInsensitive) == 0 ||
                        fam.compare(QStringLiteral("Noto Sans SC"), Qt::CaseInsensitive) == 0) {
                        bundledNoto = fam;
                        break;
                    }
                }
                if (bundledNoto.isEmpty() && !fams.isEmpty()) bundledNoto = fams.first();
                summary.usingBundledPrimary = !bundledNoto.isEmpty();
                summary.bundledFileName = chosenFile;
            }
        }
    }

    QStringList uiCandidates{
        !bundledNoto.isEmpty() ? bundledNoto : QStringLiteral("Noto Sans SC"),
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
    defaultFont.setHintingPreference(QFont::PreferNoHinting);
    defaultFont.setStyleStrategy(QFont::NoSubpixelAntialias);
    defaultFont.setVariableAxis(QFont::Tag("wght"), 465.0f);
    app.setFont(defaultFont);
    return summary;
}

}  // namespace miaopic
