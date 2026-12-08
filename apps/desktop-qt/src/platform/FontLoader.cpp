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
    while (i + 4 <= len) {
        sum += qFromBigEndian<uint32_t>(data + i);
        i += 4;
    }
    if (i < len) {
        uint8_t tail[4] = {0, 0, 0, 0};
        for (size_t j = 0; i + j < len; ++j) {
            tail[j] = data[i + j];
        }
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

/// 在内存中将内置 Noto Sans SC VF 的 OpenType `name` 表家族名隔离为 `MiaoPic Sans`（等长原地替换并重算校验和）。
/// 彻底避免本机 Windows `C:\Windows\Fonts\NotoSansSC-VF.ttf` 与应用内置 VF 同名冲突导致 `wght=600/610` 命中不同字形表出现中文乱码。
QByteArray isolateBundledNotoFamilyName(QByteArray data) {
    if (data.size() < 12) return data;
    const auto* raw = reinterpret_cast<const uint8_t*>(data.constData());
    const uint16_t numTables = qFromBigEndian<uint16_t>(raw + 4);
    if (data.size() < 12 + static_cast<qsizetype>(numTables) * 16) return data;

    int nameEntryPos = -1;
    uint32_t nameOff = 0;
    uint32_t nameLen = 0;
    uint32_t headOff = 0;
    uint32_t headLen = 0;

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
    const qsizetype storageLen = static_cast<qsizetype>(nameLen) - strOff;

    auto replaceInPlace = [&](const QByteArray& from, const QByteArray& to) -> bool {
        if (from.size() != to.size() || from.isEmpty()) return false;
        bool changed = false;
        qsizetype pos = storageStart;
        const qsizetype end = storageStart + storageLen;
        while (pos + from.size() <= end) {
            const qsizetype hit = data.indexOf(from, pos);
            if (hit < 0 || hit + from.size() > end) break;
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

    // 1) 更新 name 表目录项校验和
    auto* mut = reinterpret_cast<uint8_t*>(data.data());
    const uint32_t newNameChk = calcOpenTypeChecksum(mut + nameOff, nameLen);
    qToBigEndian<uint32_t>(newNameChk, mut + nameEntryPos + 4);

    // 2) 更新 head.checkSumAdjustment
    if (headLen >= 12 && static_cast<qsizetype>(headOff) + static_cast<qsizetype>(headLen) <= data.size()) {
        qToBigEndian<uint32_t>(0u, mut + headOff + 8);
        const uint32_t wholeChk = calcOpenTypeChecksum(mut, static_cast<size_t>(data.size()));
        const uint32_t adj = 0xB1B0AFBAu - wholeChk;
        qToBigEndian<uint32_t>(adj, mut + headOff + 8);
    }
    return data;
}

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

void cleanupStaleCachedFonts(const QString& cacheDirPath, const QString& keepFileName) {
    QDir cacheDir(cacheDirPath);
    if (!cacheDir.exists()) return;
    const QStringList candidates = cacheDir.entryList(
        {QStringLiteral("MiaoPicSans-VF-*.ttf"), QStringLiteral("MiaoPicSans-VF-*.tmp.*")},
        QDir::Files | QDir::NoSymLinks);
    for (const QString& entry : candidates) {
        if (entry == keepFileName) {
            continue;
        }
        // 若旧文件正被另一并行实例占用，remove 返回 false，静默跳过并在下次启动重试
        QFile::remove(cacheDir.filePath(entry));
    }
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
        const QString c2 = probe.filePath(QStringLiteral("v3/assets/fonts"));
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
    QString bundledNoto;
    QString chosenFile;

    if (!fontsDir.isEmpty()) {
        const QDir dir(fontsDir);
        const QStringList filters = {QStringLiteral("*.ttf")};
        const QStringList files = dir.entryList(filters, QDir::Files, QDir::Name);

        // 严格采用思源黑体 VF TrueType（优先裁剪版 Subset，其次完整 VariableFont/VF；不再加载 MiSans）
        int bestScore = -1;
        for (const QString& file : files) {
            const QString lower = file.toLower();
            if (!lower.contains(QStringLiteral("noto"))) {
                continue;
            }
            int score = 1;
            if (lower.contains(QStringLiteral("sc"))) {
                score += 10;
            }
            if (lower.contains(QStringLiteral("vf")) || lower.contains(QStringLiteral("variable")) ||
                lower.contains(QStringLiteral("wght"))) {
                score += 20;
            }
            if (lower.contains(QStringLiteral("subset"))) {
                score += 40;
            }
            if (score > bestScore) {
                bestScore = score;
                chosenFile = file;
            }
        }

        if (!chosenFile.isEmpty()) {
            const QString srcPath = dir.filePath(chosenFile);
            const QFileInfo srcInfo(srcPath);
            int fontId = -1;

            // 将家族名隔离后的 VF 字体缓存为磁盘文件并用文件映射加载（addApplicationFont），
            // 避免 addApplicationFontFromData 常驻 ~17.7 MB 私有堆副本，同时二次启动零重打补丁开销。
            if (srcInfo.exists() && srcInfo.size() > 0) {
                QString cacheBase = QStandardPaths::writableLocation(QStandardPaths::CacheLocation);
                if (cacheBase.isEmpty()) {
                    cacheBase = QDir::tempPath() + QStringLiteral("/miaopic-cache");
                }
                const QString cacheDirPath = QDir(cacheBase).filePath(QStringLiteral("fonts"));
                QDir().mkpath(cacheDirPath);
                const QString cacheFileName = QStringLiteral("MiaoPicSans-VF-%1-%2.ttf")
                                                  .arg(srcInfo.size())
                                                  .arg(srcInfo.lastModified().toMSecsSinceEpoch());
                const QString cachePath = QDir(cacheDirPath).filePath(cacheFileName);

                const QFileInfo cachedInfo(cachePath);
                if (cachedInfo.exists() && cachedInfo.size() == srcInfo.size()) {
                    fontId = QFontDatabase::addApplicationFont(cachePath);
                    if (fontId >= 0) {
                        cleanupStaleCachedFonts(cacheDirPath, cacheFileName);
                    }
                }

                if (fontId < 0) {
                    QFile fontFile(srcPath);
                    if (fontFile.open(QIODevice::ReadOnly)) {
                        const QByteArray isolatedBytes =
                            isolateBundledNotoFamilyName(fontFile.readAll());
                        if (!isolatedBytes.isEmpty()) {
                            const QString tmpPath =
                                cachePath +
                                QStringLiteral(".tmp.%1").arg(QCoreApplication::applicationPid());
                            bool wroteDisk = false;
                            {
                                QFile out(tmpPath);
                                if (out.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
                                    wroteDisk = (out.write(isolatedBytes) == isolatedBytes.size()) &&
                                                out.flush();
                                }
                            }
                            if (wroteDisk) {
                                if (!QFile::rename(tmpPath, cachePath)) {
                                    QFile::remove(tmpPath);
                                }
                                if (QFileInfo(cachePath).size() == isolatedBytes.size()) {
                                    fontId = QFontDatabase::addApplicationFont(cachePath);
                                    if (fontId >= 0) {
                                        cleanupStaleCachedFonts(cacheDirPath, cacheFileName);
                                    }
                                }
                            } else {
                                QFile::remove(tmpPath);
                            }
                            if (fontId < 0) {
                                fontId = QFontDatabase::addApplicationFontFromData(isolatedBytes);
                            }
                        }
                    }
                }
            }
            if (fontId < 0) {
                fontId = QFontDatabase::addApplicationFont(srcPath);
            }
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
                if (bundledNoto.isEmpty() && !fams.isEmpty()) {
                    bundledNoto = fams.first();
                }
                summary.usingBundledPrimary = !bundledNoto.isEmpty();
                summary.bundledFileName = chosenFile;
            }
        }
    }

    // 全局统一优先使用内置隔离家族名 MiaoPic Sans（思源黑体 VF），避免与系统已安装的 Noto Sans SC 同名冲突
    QStringList uiCandidates;
    if (!bundledNoto.isEmpty()) {
        uiCandidates.append(bundledNoto);
    } else {
        uiCandidates.append(QStringLiteral("Noto Sans SC"));
    }
    uiCandidates.append({
        QStringLiteral("Microsoft YaHei UI"),
        QStringLiteral("Segoe UI"),
        QStringLiteral("Segoe UI Symbol"),
    });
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
