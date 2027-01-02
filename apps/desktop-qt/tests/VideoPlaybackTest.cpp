#include <QDir>
#include <QFileInfo>
#include <QGuiApplication>
#include <QJsonDocument>
#include <QJsonObject>
#include <QProcess>
#include <QQuickGraphicsDevice>
#include <QQuickRenderControl>
#include <QQuickRenderTarget>
#include <QQuickWindow>
#include <QSignalSpy>
#include <QStandardPaths>
#include <QTemporaryDir>
#include <QTest>
#include <QUrl>
#include <rhi/qrhi.h>

#include <cmath>
#include <cstdlib>
#include <cstring>

#include "app/AppCoordinator.h"
#include "controllers/AppShellController.h"
#include "controllers/EngineController.h"
#include "controllers/ImportController.h"
#include "controllers/LibraryController.h"
#include "controllers/OrganizeController.h"
#include "items/VideoPlayerItem.h"
#include "miaopic_ffi.h"
#include "video/VideoRuntimeLoader.h"

namespace {

QString findFfmpegExecutable() {
    QString exe = QStandardPaths::findExecutable(QStringLiteral("ffmpeg"));
    if (!exe.isEmpty()) return exe;
    const QString winget = QStringLiteral(
        "C:/Users/11415/AppData/Local/WinGet/Packages/"
        "Gyan.FFmpeg_Microsoft.Winget.Source_8wekyb3d8bbwe/ffmpeg-9.1-full_build/bin/ffmpeg.exe");
    if (QFileInfo::exists(winget)) return winget;
    return {};
}

bool generateSyntheticMp4(const QString& outPath, QString* errOut) {
    const QString ffmpeg = findFfmpegExecutable();
    if (ffmpeg.isEmpty()) {
        if (errOut) *errOut = QStringLiteral("未在系统中找到 ffmpeg.exe，跳过合成测试视频生成");
        return false;
    }
    QProcess proc;
    proc.start(ffmpeg,
               {QStringLiteral("-y"), QStringLiteral("-hide_banner"), QStringLiteral("-loglevel"),
                QStringLiteral("error"), QStringLiteral("-f"), QStringLiteral("lavfi"),
                QStringLiteral("-i"), QStringLiteral("testsrc2=size=640x360:rate=30:duration=2.0"),
                QStringLiteral("-f"), QStringLiteral("lavfi"), QStringLiteral("-i"),
                QStringLiteral("sine=frequency=440:sample_rate=48000:duration=2.0"),
                QStringLiteral("-c:v"), QStringLiteral("libx264"), QStringLiteral("-pix_fmt"),
                QStringLiteral("yuv420p"), QStringLiteral("-g"), QStringLiteral("15"),
                QStringLiteral("-c:a"), QStringLiteral("aac"), QStringLiteral("-b:a"),
                QStringLiteral("96k"), QStringLiteral("-movflags"), QStringLiteral("+faststart"),
                outPath});
    if (!proc.waitForFinished(30000) || proc.exitCode() != 0) {
        if (errOut) {
            *errOut = QStringLiteral("ffmpeg 合成测试视频失败：%1")
                          .arg(QString::fromUtf8(proc.readAllStandardError()));
        }
        return false;
    }
    return QFileInfo::exists(outPath) && QFileInfo(outPath).size() > 0;
}

bool generateSyntheticHdr10PqMp4(const QString& outPath, QString* errOut) {
    const QString ffmpeg = findFfmpegExecutable();
    if (ffmpeg.isEmpty()) {
        if (errOut) *errOut = QStringLiteral("未找到 ffmpeg");
        return false;
    }
    // 左半区 Y10=410 (~28 nits 暗灰), 右半区 Y10=723 (~1000 nits / ~4.9x SDR 白), 中性色度 Cb=Cr=512
    QProcess proc;
    proc.start(
        ffmpeg,
        {QStringLiteral("-y"), QStringLiteral("-hide_banner"), QStringLiteral("-loglevel"),
         QStringLiteral("error"), QStringLiteral("-f"), QStringLiteral("lavfi"),
         QStringLiteral("-i"),
         QStringLiteral("nullsrc=s=320x180:r=24:d=0.5,format=yuv420p10le,"
                        "geq=lum='if(gt(X,160),723,410)':cb=512:cr=512"),
         QStringLiteral("-c:v"), QStringLiteral("libx265"), QStringLiteral("-profile:v"),
         QStringLiteral("main10"), QStringLiteral("-pix_fmt"), QStringLiteral("yuv420p10le"),
         QStringLiteral("-color_primaries"), QStringLiteral("bt2020"), QStringLiteral("-color_trc"),
         QStringLiteral("smpte2084"), QStringLiteral("-colorspace"), QStringLiteral("bt2020nc"),
         QStringLiteral("-color_range"), QStringLiteral("tv"), QStringLiteral("-x265-params"),
         QStringLiteral(
             "log-level=error:hdr10=1:repeat-headers=1:colorprim=bt2020:transfer=smpte2084:"
             "colormatrix=bt2020nc:max-cll=1000,400:"
             "master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1)"),
         QStringLiteral("-tag:v"), QStringLiteral("hvc1"), outPath});
    if (!proc.waitForFinished(30000) || proc.exitCode() != 0) {
        if (errOut) {
            *errOut = QStringLiteral("ffmpeg 合成 HDR10 PQ 视频失败：%1")
                          .arg(QString::fromUtf8(proc.readAllStandardError()));
        }
        return false;
    }
    return QFileInfo::exists(outPath) && QFileInfo(outPath).size() > 0;
}

bool generateSyntheticHlgMp4(const QString& outPath, QString* errOut) {
    const QString ffmpeg = findFfmpegExecutable();
    if (ffmpeg.isEmpty()) {
        if (errOut) *errOut = QStringLiteral("未找到 ffmpeg");
        return false;
    }
    QProcess proc;
    proc.start(
        ffmpeg,
        {QStringLiteral("-y"), QStringLiteral("-hide_banner"), QStringLiteral("-loglevel"),
         QStringLiteral("error"), QStringLiteral("-f"), QStringLiteral("lavfi"),
         QStringLiteral("-i"),
         QStringLiteral("nullsrc=s=320x180:r=24:d=0.5,format=yuv420p10le,"
                        "geq=lum='if(gt(X,160),850,410)':cb=512:cr=512"),
         QStringLiteral("-c:v"), QStringLiteral("libx265"), QStringLiteral("-profile:v"),
         QStringLiteral("main10"), QStringLiteral("-pix_fmt"), QStringLiteral("yuv420p10le"),
         QStringLiteral("-color_primaries"), QStringLiteral("bt2020"), QStringLiteral("-color_trc"),
         QStringLiteral("arib-std-b67"), QStringLiteral("-colorspace"), QStringLiteral("bt2020nc"),
         QStringLiteral("-color_range"), QStringLiteral("tv"), QStringLiteral("-x265-params"),
         QStringLiteral(
             "log-level=error:repeat-headers=1:colorprim=bt2020:transfer=arib-std-b67:"
             "colormatrix=bt2020nc"),
         QStringLiteral("-tag:v"), QStringLiteral("hvc1"), outPath});
    if (!proc.waitForFinished(30000) || proc.exitCode() != 0) {
        if (errOut) {
            *errOut = QStringLiteral("ffmpeg 合成 HLG 视频失败：%1")
                          .arg(QString::fromUtf8(proc.readAllStandardError()));
        }
        return false;
    }
    return QFileInfo::exists(outPath) && QFileInfo(outPath).size() > 0;
}

float halfBitsToFloat(uint16_t h) noexcept {
    const uint32_t sign = (static_cast<uint32_t>(h & 0x8000u)) << 16;
    const uint32_t exp = (h >> 10) & 0x1Fu;
    const uint32_t mant = h & 0x03FFu;
    uint32_t bits = 0;
    if (exp == 0) {
        if (mant == 0) {
            bits = sign;
        } else {
            float v = std::ldexp(static_cast<float>(mant), -24);
            return sign ? -v : v;
        }
    } else if (exp == 31) {
        bits = sign | 0x7F800000u | (mant << 13);
    } else {
        bits = sign | ((exp + 112u) << 23) | (mant << 13);
    }
    float out = 0.0f;
    std::memcpy(&out, &bits, sizeof(out));
    return out;
}

}  // namespace

class VideoPlaybackTest : public QObject {
    Q_OBJECT

private slots:
    void initTestCase() {
        QVERIFY(m_tmp.isValid());
        m_videoPath = m_tmp.filePath(QStringLiteral("sample_ref.mp4"));
        QString err;
        if (!generateSyntheticMp4(m_videoPath, &err)) {
            QSKIP(qPrintable(err));
        }
    }

    void probeAndExtractFrameWorks() {
        auto& loader = miaopic::VideoRuntimeLoader::instance();
        QVERIFY2(loader.isAvailable(), "开发态构建目录下应可动态加载 miaopic_video.dll");

        MiaoVideoProbeInfo info{};
        QVERIFY(loader.probeVideo(m_videoPath, &info));
        QCOMPARE(info.width, 640u);
        QCOMPARE(info.height, 360u);
        QVERIFY2(info.duration_ms >= 1800 && info.duration_ms <= 2200,
                 qPrintable(QStringLiteral("unexpected duration_ms=%1").arg(info.duration_ms)));
        QCOMPARE(info.fps_num / std::max(1, info.fps_den), 30);
        QCOMPARE(QString::fromUtf8(info.video_codec), QStringLiteral("h264"));
        QCOMPARE(info.has_audio, static_cast<uint8_t>(1));

        MiaoVideoProbeInfo info2{};
        QImage frame;
        QVERIFY(loader.extractFrameRgba(m_videoPath, -1, 320, &info2, frame));
        QVERIFY(!frame.isNull());
        QCOMPARE(frame.width(), 320);
        QCOMPARE(frame.height(), 180);
    }

    void missingEngineGracefulFallbackAndPluginHotLoadUnload() {
        auto& loader = miaopic::VideoRuntimeLoader::instance();
        QVERIFY(loader.isAvailable());
        const QString sourceDllPath = loader.loadedLibraryPath();
        QVERIFY(!sourceDllPath.isEmpty());
        const QDir sourceDir = QFileInfo(sourceDllPath).dir();

        // 无论用例是否提前返回，始终恢复默认回退查找，避免污染后续测试用例
        struct LoaderGuard {
            miaopic::VideoRuntimeLoader& l;
            ~LoaderGuard() {
                l.setAllowFallbackSearch(true);
                l.configureFromPluginDir(QString(), true);
            }
        } guard{loader};

        // 1. 模拟未安装视频引擎插件的洁净主程序环境：零崩溃，自动进入 missing_engine 态
        loader.setAllowFallbackSearch(false);
        loader.unload();
        QVERIFY(!loader.isAvailable());

        miaopic::VideoPlayerItem player;
        QCOMPARE(player.engineAvailable(), false);
        player.setAutoPlay(false);
        player.setMuted(true);
        player.setActive(true);
        player.setSourcePath(m_videoPath);
        QCOMPARE(player.status(), QStringLiteral("missing_engine"));
        QVERIFY(!player.hasFrame());

        // 2. 模拟插件商店将 miaopic_video.dll + FFmpeg DLL 解压到独立插件目录并热加载
        const QString pluginDir = m_tmp.filePath(QStringLiteral("plugins/miaopic-video-ffmpeg"));
        QVERIFY(QDir().mkpath(pluginDir));
        const QStringList patterns = {
            QStringLiteral("miaopic_video.dll"), QStringLiteral("avcodec-*.dll"),
            QStringLiteral("avformat-*.dll"),    QStringLiteral("avutil-*.dll"),
            QStringLiteral("swscale-*.dll"),     QStringLiteral("swresample-*.dll"),
        };
        int copied = 0;
        for (const QString& pat : patterns) {
            const QFileInfoList hits = sourceDir.entryInfoList({pat}, QDir::Files);
            for (const QFileInfo& fi : hits) {
                QVERIFY(QFile::copy(fi.absoluteFilePath(), QDir(pluginDir).filePath(fi.fileName())));
                ++copied;
            }
        }
        QVERIFY2(copied >= 6, qPrintable(QStringLiteral("expected >=6 plugin DLLs, got %1").arg(copied)));

        QVERIFY(loader.configureFromPluginDir(pluginDir, true));
        QTRY_VERIFY_WITH_TIMEOUT(player.engineAvailable(), 2000);
        QTRY_VERIFY_WITH_TIMEOUT(player.hasFrame() && player.status() == QStringLiteral("ready"),
                                 5000);
        QCOMPARE(player.naturalWidth(), 640);
        QCOMPARE(player.naturalHeight(), 360);

        // 3. 模拟卸载插件：热卸载必须同步释放全部 DLL 句柄，使 Windows 可立即删除插件目录
        loader.unload();
        QCOMPARE(player.engineAvailable(), false);
        QCOMPARE(player.status(), QStringLiteral("missing_engine"));
        QVERIFY2(QDir(pluginDir).removeRecursively(),
                 "热卸载后 Windows 应立即释放 DLL 文件锁并允许删除插件目录");

        // 恢复默认回退查找，供后续测试继续运行
        loader.setAllowFallbackSearch(true);
        QVERIFY(loader.configureFromPluginDir(QString(), true));
        player.prepareForSwitch();
    }

    void playbackSpeedScrubFrameStepAndCaptureWork() {
        miaopic::VideoPlayerItem player;
        player.setAutoPlay(false);
        player.setMuted(true);
        player.setLoop(false);
        player.setActive(true);
        player.setSourcePath(m_videoPath);

        QTRY_VERIFY_WITH_TIMEOUT(player.hasFrame() && player.status() == QStringLiteral("ready"),
                                 5000);
        QCOMPARE(player.naturalWidth(), 640);
        QCOMPARE(player.naturalHeight(), 360);
        QVERIFY(player.durationMs() >= 1800);
        QVERIFY(player.hasAudio());

        // 1. 播放 / 暂停与倍速切换
        player.setSpeed(2.0);
        QCOMPARE(player.speed(), 2.0);
        player.play();
        QTRY_VERIFY_WITH_TIMEOUT(player.playing(), 2000);
        QTRY_VERIFY_WITH_TIMEOUT(player.positionMs() >= 250, 3000);

        player.pause();
        QTRY_VERIFY_WITH_TIMEOUT(!player.playing(), 2000);
        const qint64 pausedPos = player.positionMs();
        QTest::qWait(120);
        QCOMPARE(player.positionMs(), pausedPos);

        player.stepSpeed(-1);
        QCOMPARE(player.speed(), 1.5);

        // 2. 进度条拖拽预览 + 松手精准定位
        player.beginScrub();
        QVERIFY(player.scrubbing());
        player.scrubToMs(850);
        player.endScrub(1000);
        QTRY_VERIFY_WITH_TIMEOUT(
            !player.scrubbing() && std::abs(player.positionMs() - 1000) <= 50, 3000);

        // 3. 精确逐帧前进 (+1) 与回退 (-1)
        const qint64 p0 = player.positionMs();
        player.stepForward();
        QTRY_VERIFY_WITH_TIMEOUT(player.positionMs() > p0, 2000);
        const qint64 p1 = player.positionMs();
        QVERIFY2(p1 - p0 <= 80,
                 qPrintable(QStringLiteral("expected single frame step, got p0=%1 p1=%2").arg(p0).arg(p1)));

        player.stepForward();
        QTRY_VERIFY_WITH_TIMEOUT(player.positionMs() > p1, 2000);
        const qint64 p2 = player.positionMs();
        QVERIFY(p2 > p1);

        player.stepBackward();
        QTRY_VERIFY_WITH_TIMEOUT(player.positionMs() == p1, 2000);
        player.stepBackward();
        QTRY_VERIFY_WITH_TIMEOUT(player.positionMs() == p0, 2000);

        // 连续跨 GOP 回退校验（验证环形缓存越界自动回溯重解）
        qint64 prevPts = player.positionMs();
        for (int i = 0; i < 6; ++i) {
            player.stepBackward();
            QTRY_VERIFY_WITH_TIMEOUT(player.positionMs() < prevPts, 3000);
            prevPts = player.positionMs();
        }

        // 4. 全分辨率当前帧截取（含旋转变换校验）
        const QImage rawFrame = player.grabCurrentFrameImage(false, false, 0);
        QVERIFY(!rawFrame.isNull());
        QCOMPARE(rawFrame.width(), 640);
        QCOMPARE(rawFrame.height(), 360);

        const QImage rotFrame = player.grabCurrentFrameImage(true, false, 90);
        QVERIFY(!rotFrame.isNull());
        QCOMPARE(rotFrame.width(), 360);
        QCOMPARE(rotFrame.height(), 640);

        player.prepareForSwitch();
        QVERIFY(!player.hasFrame());
        QCOMPARE(player.status(), QStringLiteral("idle"));
    }

    void importVideoAndCaptureFrameRecordsLineage() {
        const QString libDir = m_tmp.filePath(QStringLiteral("video-lib"));
        QVERIFY(QDir().mkpath(libDir));
        const QString dbPath = QDir(libDir).filePath(QStringLiteral("library.db"));
        qputenv("MIAOPIC_LIBRARY_DB", dbPath.toUtf8());

        miaopic::AppCoordinator coordinator;
        miaopic::AppCoordinator::Options opts;
        opts.disableBackgroundPregen = true;
        opts.disableSystemTray = true;
        opts.disableAutoUpdateCheck = true;
        opts.customConfigDir = m_tmp.filePath(QStringLiteral("cfg"));
        auto* guiApp = qobject_cast<QGuiApplication*>(QCoreApplication::instance());
        QVERIFY(guiApp != nullptr);
        coordinator.initialize(*guiApp, miaopic::FontLoadSummary{}, opts);

        QTRY_VERIFY_WITH_TIMEOUT(coordinator.library().libraryOpen(), 5000);

        // 新建目标文件夹并导入 MP4 视频
        coordinator.organize().createFolder(QString(), QStringLiteral("分镜参考"));
        QTRY_VERIFY_WITH_TIMEOUT(!coordinator.library().flatFolders().isEmpty(), 4000);
        const QString folderId =
            coordinator.library().flatFolders().first().toMap().value(QStringLiteral("id")).toString();
        QVERIFY(!folderId.isEmpty());

        QSignalSpy impSpy(&coordinator.importCtrl(), &miaopic::ImportController::importCompleted);
        coordinator.importCtrl().importPaths({m_videoPath}, QStringLiteral("managed"), folderId);
        QTRY_VERIFY_WITH_TIMEOUT(impSpy.count() >= 1, 10000);
        QTRY_VERIFY_WITH_TIMEOUT(coordinator.library().currentAssetCount() >= 1, 5000);

        const QVariantMap card = coordinator.library().assetAt(0);
        const QString videoAssetId = card.value(QStringLiteral("id")).toString();
        QVERIFY(!videoAssetId.isEmpty());
        QCOMPARE(card.value(QStringLiteral("isVideo")).toBool(), true);
        QCOMPARE(card.value(QStringLiteral("mediaKind")).toString(), QStringLiteral("video"));
        QCOMPARE(card.value(QStringLiteral("naturalWidth")).toInt(), 640);
        QCOMPARE(card.value(QStringLiteral("naturalHeight")).toInt(), 360);
        QVERIFY(card.value(QStringLiteral("durationMs")).toLongLong() >= 1800);

        // 验证详情面板 videoMeta 字段完整回传
        coordinator.organize().loadAssetDetail(videoAssetId);
        QTRY_VERIFY_WITH_TIMEOUT(
            coordinator.organize().activeDetail().value(QStringLiteral("id")).toString() ==
                videoAssetId,
            4000);
        const QVariantMap detail = coordinator.organize().activeDetail();
        QCOMPARE(detail.value(QStringLiteral("isVideo")).toBool(), true);
        const QVariantMap vm = detail.value(QStringLiteral("videoMeta")).toMap();
        QCOMPARE(vm.value(QStringLiteral("videoCodec")).toString(), QStringLiteral("h264"));
        QCOMPARE(vm.value(QStringLiteral("hasAudio")).toBool(), true);

        // 使用 VideoPlayerItem 打开该视频并执行「截帧入库（默认动作 + 血缘记录）」
        miaopic::VideoPlayerItem player;
        player.setAutoPlay(false);
        player.setMuted(true);
        player.setActive(true);
        player.setSourcePath(card.value(QStringLiteral("absPath")).toString());
        QTRY_VERIFY_WITH_TIMEOUT(player.hasFrame(), 5000);
        player.seekMs(600);
        QTRY_VERIFY_WITH_TIMEOUT(std::abs(player.positionMs() - 600) <= 100, 3000);

        const int beforeImpCount = impSpy.count();
        player.captureToLibrary(videoAssetId, card.value(QStringLiteral("fileName")).toString(),
                                folderId, false, false, 0);
        QTRY_VERIFY_WITH_TIMEOUT(impSpy.count() > beforeImpCount, 8000);
        QTRY_VERIFY_WITH_TIMEOUT(coordinator.library().countAll() >= 2, 5000);

        // 默认开启素材叠放收拢时，截帧 PNG 自动作为 lineage 血缘叠封面展示在画廊中（1 张收拢叠卡）
        QString capturedId;
        QTRY_VERIFY_WITH_TIMEOUT(([&]() {
            for (int i = 0; i < coordinator.library().currentAssetCount(); ++i) {
                const QVariantMap m = coordinator.library().assetAt(i);
                if (m.value(QStringLiteral("id")).toString() != videoAssetId) {
                    capturedId = m.value(QStringLiteral("id")).toString();
                    return !capturedId.isEmpty();
                }
            }
            return false;
        })(), 5000);
        QCOMPARE(coordinator.library().currentAssetCount(), 1);
        const QVariantMap capCard = coordinator.library().assetById(capturedId);
        QCOMPARE(capCard.value(QStringLiteral("ext")).toString(), QStringLiteral("PNG"));
        QCOMPARE(capCard.value(QStringLiteral("naturalWidth")).toInt(), 640);
        QCOMPARE(capCard.value(QStringLiteral("naturalHeight")).toInt(), 360);
        QVERIFY(capCard.value(QStringLiteral("stackCount")).toInt() >= 2);

        // 切至平铺模式后视频与截帧应全部展开
        coordinator.library().setCollapseStacks(false);
        QTRY_VERIFY_WITH_TIMEOUT(coordinator.library().currentAssetCount() >= 2, 5000);
        coordinator.library().setCollapseStacks(true);
        QTRY_COMPARE_WITH_TIMEOUT(coordinator.library().currentAssetCount(), 1, 5000);

        // 验证截帧 PNG 自动归属目标文件夹并已由 asset_lineage 自动建立 lineage 血缘叠
        coordinator.organize().loadAssetDetail(capturedId);
        QTRY_VERIFY_WITH_TIMEOUT(
            coordinator.organize().activeDetail().value(QStringLiteral("id")).toString() ==
                capturedId,
            4000);
        const QVariantMap capDetail = coordinator.organize().activeDetail();
        const QVariantList capFolders = capDetail.value(QStringLiteral("folders")).toList();
        bool inTargetFolder = false;
        for (const QVariant& fv : capFolders) {
            if (fv.toMap().value(QStringLiteral("id")).toString() == folderId) {
                inTargetFolder = true;
                break;
            }
        }
        QVERIFY2(inTargetFolder, "截取帧应直接归入当前目标文件夹");
        const QVariantMap capStack = capDetail.value(QStringLiteral("stack")).toMap();
        QCOMPARE(capStack.value(QStringLiteral("kind")).toString(), QStringLiteral("lineage"));
        QVERIFY(capStack.value(QStringLiteral("itemCount")).toInt() >= 2);

        player.prepareForSwitch();
        coordinator.teardown();
        qunsetenv("MIAOPIC_LIBRARY_DB");
    }

    void nv12ShaderBindsBothPlanesAndDecodesTrueColors() {
        const QString ffmpeg = findFfmpegExecutable();
        if (ffmpeg.isEmpty()) {
            QSKIP("未找到 ffmpeg，跳过色彩验证测试");
        }

        const QString redMp4 = m_tmp.filePath(QStringLiteral("pure_red_bt709.mp4"));
        {
            QProcess proc;
            proc.start(ffmpeg,
                       {QStringLiteral("-y"), QStringLiteral("-hide_banner"),
                        QStringLiteral("-loglevel"), QStringLiteral("error"),
                        QStringLiteral("-f"), QStringLiteral("lavfi"), QStringLiteral("-i"),
                        QStringLiteral("color=c=0xE62020:s=320x180:r=24:d=0.5"),
                        QStringLiteral("-vf"),
                        QStringLiteral("scale=in_range=full:out_color_matrix=bt709:out_range=tv"),
                        QStringLiteral("-c:v"), QStringLiteral("libx264"), QStringLiteral("-pix_fmt"),
                        QStringLiteral("yuv420p"), QStringLiteral("-colorspace"),
                        QStringLiteral("bt709"), QStringLiteral("-color_primaries"),
                        QStringLiteral("bt709"), QStringLiteral("-color_trc"),
                        QStringLiteral("bt709"), QStringLiteral("-color_range"),
                        QStringLiteral("tv"), redMp4});
            QVERIFY2(proc.waitForFinished(30000) && proc.exitCode() == 0,
                     qPrintable(QString::fromUtf8(proc.readAllStandardError())));
        }

        const QString blueMp4 = m_tmp.filePath(QStringLiteral("pure_blue_pc_bt601.mp4"));
        {
            QProcess proc;
            proc.start(ffmpeg,
                       {QStringLiteral("-y"), QStringLiteral("-hide_banner"),
                        QStringLiteral("-loglevel"), QStringLiteral("error"),
                        QStringLiteral("-f"), QStringLiteral("lavfi"), QStringLiteral("-i"),
                        QStringLiteral("color=c=0x2040E6:s=320x180:r=24:d=0.5"),
                        QStringLiteral("-vf"),
                        QStringLiteral("scale=in_range=full:out_color_matrix=bt470bg:out_range=pc"),
                        QStringLiteral("-c:v"), QStringLiteral("libx264"), QStringLiteral("-pix_fmt"),
                        QStringLiteral("yuvj420p"), QStringLiteral("-colorspace"),
                        QStringLiteral("bt470bg"), QStringLiteral("-color_range"),
                        QStringLiteral("pc"), blueMp4});
            QVERIFY2(proc.waitForFinished(30000) && proc.exitCode() == 0,
                     qPrintable(QString::fromUtf8(proc.readAllStandardError())));
        }

        // 1. 真实 D3D11 RHI 离屏渲染管线端到端验证：校验 video_nv12.frag 双平面采样 (binding=1 Y + binding=2 UV)
#if defined(Q_OS_WIN)
        {
            QRhiD3D11InitParams rhiParams;
            std::unique_ptr<QRhi> rhi(QRhi::create(QRhi::D3D11, &rhiParams));
            QVERIFY2(rhi != nullptr, "应能创建 D3D11 RHI 以执行 GPU 着色器色彩回归测试");

            const QSize kSize(320, 180);
            std::unique_ptr<QRhiTexture> colorTex(rhi->newTexture(
                QRhiTexture::RGBA8, kSize, 1,
                QRhiTexture::RenderTarget | QRhiTexture::UsedAsTransferSource));
            QVERIFY(colorTex && colorTex->create());
            std::unique_ptr<QRhiTextureRenderTarget> rt(
                rhi->newTextureRenderTarget(QRhiTextureRenderTargetDescription(colorTex.get())));
            std::unique_ptr<QRhiRenderPassDescriptor> rp(rt->newCompatibleRenderPassDescriptor());
            rt->setRenderPassDescriptor(rp.get());
            QVERIFY(rt->create());

            QQuickWindow::setGraphicsApi(QSGRendererInterface::Direct3D11);
            QQuickRenderControl rc;
            QQuickWindow win(&rc);
            win.setGraphicsDevice(QQuickGraphicsDevice::fromRhi(rhi.get()));
            win.setRenderTarget(QQuickRenderTarget::fromRhiRenderTarget(rt.get()));
            win.resize(kSize);
            win.setColor(Qt::black);
            if (rc.initialize()) {
                miaopic::VideoPlayerItem player(win.contentItem());
                player.setWidth(kSize.width());
                player.setHeight(kSize.height());
                player.setAutoPlay(false);
                player.setMuted(true);
                player.setActive(true);

                auto renderAndSampleCenter = [&](const QString& path) -> QColor {
                    player.setSourcePath(path);
                    QElapsedTimer timer;
                    timer.start();
                    while (!player.hasFrame() && timer.elapsed() < 5000) {
                        QCoreApplication::processEvents(QEventLoop::AllEvents, 20);
                    }
                    if (!player.hasFrame()) return {};
                    // 连续渲染两帧确保首帧纹理创建与上传全部完成
                    QByteArray pixels;
                    for (int pass = 0; pass < 2; ++pass) {
                        rc.beginFrame();
                        rc.polishItems();
                        rc.sync();
                        rc.render();
                        QRhiReadbackResult rb;
                        bool done = false;
                        rb.completed = [&]() { done = true; };
                        auto* u = rhi->nextResourceUpdateBatch();
                        u->readBackTexture(QRhiReadbackDescription(colorTex.get()), &rb);
                        rc.commandBuffer()->resourceUpdate(u);
                        rc.endFrame();
                        rhi->finish();
                        if (done && rb.data.size() >= kSize.width() * kSize.height() * 4) {
                            pixels = rb.data;
                        }
                    }
                    if (pixels.size() < kSize.width() * kSize.height() * 4) return {};
                    const int cx = kSize.width() / 2;
                    const int cy = kSize.height() / 2;
                    const int off = (cy * kSize.width() + cx) * 4;
                    const auto* p = reinterpret_cast<const uint8_t*>(pixels.constData());
                    return QColor(p[off], p[off + 1], p[off + 2], p[off + 3]);
                };

                const QColor gpuRed = renderAndSampleCenter(redMp4);
                QVERIFY2(gpuRed.isValid() && gpuRed.red() >= 200 && gpuRed.green() <= 60 &&
                             gpuRed.blue() <= 60,
                         qPrintable(QStringLiteral("GPU NV12 pure red rendered wrong RGB=(%1,%2,%3)")
                                        .arg(gpuRed.red())
                                        .arg(gpuRed.green())
                                        .arg(gpuRed.blue())));

                const QColor gpuBlue = renderAndSampleCenter(blueMp4);
                QVERIFY2(
                    gpuBlue.isValid() && gpuBlue.red() <= 60 && gpuBlue.green() <= 90 &&
                        gpuBlue.blue() >= 200,
                    qPrintable(
                        QStringLiteral("GPU NV12 full-range blue rendered wrong RGB=(%1,%2,%3)")
                            .arg(gpuBlue.red())
                            .arg(gpuBlue.green())
                            .arg(gpuBlue.blue())));

                // 同步校验 CPU 截帧（grabCurrentFrameImage）色彩一致
                const QImage cpuBlue = player.grabCurrentFrameImage(false, false, 0);
                QVERIFY(!cpuBlue.isNull());
                const QColor cpuBluePx =
                    cpuBlue.pixelColor(cpuBlue.width() / 2, cpuBlue.height() / 2);
                QVERIFY2(cpuBluePx.red() <= 60 && cpuBluePx.green() <= 90 &&
                             cpuBluePx.blue() >= 200,
                         qPrintable(QStringLiteral("CPU blue RGB=(%1,%2,%3)")
                                        .arg(cpuBluePx.red())
                                        .arg(cpuBluePx.green())
                                        .arg(cpuBluePx.blue())));

                player.prepareForSwitch();
                player.setParentItem(nullptr);
                rc.invalidate();
            } else {
                // 非默认图形后端（如 QT_QPA_PLATFORM=offscreen 强制 software）回退到 CPU 截帧色彩校验
                miaopic::VideoPlayerItem player;
                player.setAutoPlay(false);
                player.setMuted(true);
                player.setActive(true);
                player.setSourcePath(blueMp4);
                QTRY_VERIFY_WITH_TIMEOUT(player.hasFrame(), 5000);
                const QImage cpuBlue = player.grabCurrentFrameImage(false, false, 0);
                QVERIFY(!cpuBlue.isNull());
                const QColor cpuBluePx =
                    cpuBlue.pixelColor(cpuBlue.width() / 2, cpuBlue.height() / 2);
                QVERIFY2(cpuBluePx.red() <= 60 && cpuBluePx.green() <= 90 &&
                             cpuBluePx.blue() >= 200,
                         qPrintable(QStringLiteral("CPU blue RGB=(%1,%2,%3)")
                                        .arg(cpuBluePx.red())
                                        .arg(cpuBluePx.green())
                                        .arg(cpuBluePx.blue())));
                player.prepareForSwitch();
            }
        }
#endif

        // 2. 校验抽帧 API 缩略图与 CPU 截帧颜色一致
        QImage thumbRed;
        QVERIFY(miaopic::VideoRuntimeLoader::instance().extractFrameRgba(redMp4, 0, 0, nullptr,
                                                                         thumbRed));
        QVERIFY(!thumbRed.isNull() && thumbRed.width() == 320 && thumbRed.height() == 180);
        const QColor midRed = thumbRed.pixelColor(thumbRed.width() / 2, thumbRed.height() / 2);
        QVERIFY2(midRed.red() >= 200 && midRed.green() <= 60 && midRed.blue() <= 60,
                 qPrintable(QStringLiteral("unexpected thumb red RGB=(%1,%2,%3)")
                                .arg(midRed.red())
                                .arg(midRed.green())
                                .arg(midRed.blue())));

        // 3. 校验另存为默认 URL 始终包含真实可写父目录（无盘符 file:///xxx.png 会指向 C:\ 导致无权限）
        miaopic::VideoPlayerItem saveCheckPlayer;
        const QUrl suggestedUrl = saveCheckPlayer.suggestedFrameSaveUrl(
            QStringLiteral("演示:片段#1?.mp4"), QUrl::fromLocalFile(m_tmp.path()));
        QVERIFY(suggestedUrl.isValid() && suggestedUrl.isLocalFile());
        const QString suggestedLocal = suggestedUrl.toLocalFile();
        QVERIFY2(!suggestedLocal.startsWith(QLatin1Char('/')),
                 qPrintable(QStringLiteral("Windows 路径不应是无盘符根路径: %1").arg(suggestedLocal)));
        QCOMPARE(QFileInfo(suggestedLocal).absolutePath(), QFileInfo(m_tmp.path()).absoluteFilePath());
        QVERIFY(suggestedLocal.endsWith(QStringLiteral(".png")));
        QVERIFY(!QFileInfo(suggestedLocal).fileName().contains(QLatin1Char(':')));
        QVERIFY(!QFileInfo(suggestedLocal).fileName().contains(QLatin1Char('?')));

        // 实测通过 saveCurrentFrameToFile 异步保存 PNG 到临时目录可读可写
        saveCheckPlayer.setAutoPlay(false);
        saveCheckPlayer.setMuted(true);
        saveCheckPlayer.setActive(true);
        saveCheckPlayer.setSourcePath(redMp4);
        QTRY_VERIFY_WITH_TIMEOUT(saveCheckPlayer.hasFrame(), 5000);
        const QString outPng = m_tmp.filePath(QStringLiteral("saved_frame_check.png"));
        saveCheckPlayer.saveCurrentFrameToFile(QUrl::fromLocalFile(outPng), false, false, 0);
        QTRY_VERIFY_WITH_TIMEOUT(QFileInfo::exists(outPng) && QFileInfo(outPng).size() > 100, 5000);
        QImage reloaded(outPng);
        QVERIFY(!reloaded.isNull());
        QCOMPARE(reloaded.size(), QSize(320, 180));
        saveCheckPlayer.prepareForSwitch();
    }

    void hdr10PqAndHlgPipelineP010RenderAndUltraHdrCaptureWork() {
        auto& loader = miaopic::VideoRuntimeLoader::instance();
        QVERIFY(loader.isAvailable());
        QVERIFY2(loader.runtimeAbiVersion() >= 3u && loader.hdrVideoSupported(),
                 "miaopic_video.dll 应支持 ABI v3 (10-bit P010 + HDR RGBA16F 导出)");

        const QString pqPath = m_tmp.filePath(QStringLiteral("hdr10_pq_10bit.mp4"));
        const QString hlgPath = m_tmp.filePath(QStringLiteral("hdr_hlg_10bit.mp4"));
        QString err;
        if (!generateSyntheticHdr10PqMp4(pqPath, &err)) {
            QSKIP(qPrintable(err));
        }
        if (!generateSyntheticHlgMp4(hlgPath, &err)) {
            QSKIP(qPrintable(err));
        }

        // 1. 验证 10-bit PQ 视频元数据、P010 解码、多格式截帧（默认 UltraHDR JPG / OpenEXR / SDR PNG）
        {
            miaopic::VideoPlayerItem player;
            player.setAutoPlay(false);
            player.setMuted(true);
            player.setActive(true);
            player.setSourcePath(pqPath);

            QTRY_VERIFY_WITH_TIMEOUT(player.hasFrame() && player.status() == QStringLiteral("ready"),
                                     6000);
            QCOMPARE(player.isHdrVideo(), true);
            QCOMPARE(player.hdrKind(), QStringLiteral("pq"));
            QCOMPARE(player.bitDepth(), 10);
            QCOMPARE(player.colorPrimariesLabel(), QStringLiteral("BT.2020"));
            QVERIFY2(player.maxNits() >= 900.0f && player.maxNits() <= 1100.0f,
                     qPrintable(QStringLiteral("unexpected maxNits=%1").arg(player.maxNits())));

            // HDR 视频默认截帧扩展名应为 .jpg (UltraHDR JPG)
            QVERIFY(player.suggestedFrameFileName(QStringLiteral("hdr_demo.mp4"))
                        .endsWith(QStringLiteral(".jpg")));
            QVERIFY(player.suggestedFrameFileName(QStringLiteral("hdr_demo.mp4"),
                                                  QStringLiteral("exr"))
                        .endsWith(QStringLiteral(".exr")));
            QVERIFY(player.suggestedFrameFileName(QStringLiteral("hdr_demo.mp4"),
                                                  QStringLiteral("png"))
                        .endsWith(QStringLiteral(".png")));

            // 验证默认 UltraHDR JPG / OpenEXR / SDR PNG 三格式字节流魔数
            const QByteArray uhdrBytes = player.grabEncodedFrameBytes(QStringLiteral("auto"));
            QVERIFY2(uhdrBytes.size() > 512 && static_cast<uint8_t>(uhdrBytes[0]) == 0xFF &&
                         static_cast<uint8_t>(uhdrBytes[1]) == 0xD8,
                     "默认 HDR 截帧应输出有效 UltraHDR JPEG");
            QVERIFY2(uhdrBytes.contains("hdrgm") || uhdrBytes.contains("21496"),
                     "UltraHDR JPEG 应包含 ISO 21496-1 / hdrgm GainMap 元数据");

            const QByteArray exrBytes = player.grabEncodedFrameBytes(QStringLiteral("exr"));
            QVERIFY2(exrBytes.size() > 128 && static_cast<uint8_t>(exrBytes[0]) == 0x76 &&
                         static_cast<uint8_t>(exrBytes[1]) == 0x2F &&
                         static_cast<uint8_t>(exrBytes[2]) == 0x31 &&
                         static_cast<uint8_t>(exrBytes[3]) == 0x01,
                     "OpenEXR 截帧应输出有效 EXR 魔数");

            const QByteArray pngBytes = player.grabEncodedFrameBytes(QStringLiteral("png"));
            QVERIFY2(pngBytes.size() > 128 && static_cast<uint8_t>(pngBytes[0]) == 0x89 &&
                         pngBytes[1] == 'P' && pngBytes[2] == 'N' && pngBytes[3] == 'G',
                     "SDR PNG 截帧应输出有效 PNG 魔数");

            // 2. 验证 HLG 10-bit 切换同样识别准确且可输出 UltraHDR JPG
            player.setSourcePath(hlgPath);
            QTRY_VERIFY_WITH_TIMEOUT(player.hasFrame() && player.hdrKind() == QStringLiteral("hlg"),
                                     6000);
            QCOMPARE(player.isHdrVideo(), true);
            QCOMPARE(player.bitDepth(), 10);
            const QByteArray hlgUhdr = player.grabEncodedFrameBytes(QStringLiteral("auto"));
            QVERIFY2(hlgUhdr.size() > 512 && static_cast<uint8_t>(hlgUhdr[0]) == 0xFF &&
                         static_cast<uint8_t>(hlgUhdr[1]) == 0xD8,
                     "HLG 视频默认截帧应输出有效 UltraHDR JPEG");

            player.prepareForSwitch();
        }

        // 3. D3D11 RHI GPU 10-bit P010 着色器端到端回读验证（R16 + RG16 双平面）
#if defined(Q_OS_WIN)
        {
            QRhiD3D11InitParams rhiParams;
            std::unique_ptr<QRhi> rhi(QRhi::create(QRhi::D3D11, &rhiParams));
            if (rhi && rhi->isTextureFormatSupported(QRhiTexture::R16) &&
                rhi->isTextureFormatSupported(QRhiTexture::RG16)) {
                const QSize kSize(320, 180);
                std::unique_ptr<QRhiTexture> colorTex(rhi->newTexture(
                    QRhiTexture::RGBA8, kSize, 1,
                    QRhiTexture::RenderTarget | QRhiTexture::UsedAsTransferSource));
                QVERIFY(colorTex && colorTex->create());
                std::unique_ptr<QRhiTextureRenderTarget> rt(rhi->newTextureRenderTarget(
                    QRhiTextureRenderTargetDescription(colorTex.get())));
                std::unique_ptr<QRhiRenderPassDescriptor> rp(rt->newCompatibleRenderPassDescriptor());
                rt->setRenderPassDescriptor(rp.get());
                QVERIFY(rt->create());

                QQuickWindow::setGraphicsApi(QSGRendererInterface::Direct3D11);
                QQuickRenderControl rc;
                QQuickWindow win(&rc);
                win.setGraphicsDevice(QQuickGraphicsDevice::fromRhi(rhi.get()));
                win.setRenderTarget(QQuickRenderTarget::fromRhiRenderTarget(rt.get()));
                win.resize(kSize);
                win.setColor(Qt::black);
                if (rc.initialize()) {
                    miaopic::VideoPlayerItem player(win.contentItem());
                    player.setWidth(kSize.width());
                    player.setHeight(kSize.height());
                    player.setAutoPlay(false);
                    player.setMuted(true);
                    player.setActive(true);
                    player.setSourcePath(pqPath);

                    QTRY_VERIFY_WITH_TIMEOUT(player.hasFrame(), 6000);
                    QByteArray pixels;
                    for (int pass = 0; pass < 2; ++pass) {
                        rc.beginFrame();
                        rc.polishItems();
                        rc.sync();
                        rc.render();
                        QRhiReadbackResult rb;
                        bool done = false;
                        rb.completed = [&]() { done = true; };
                        auto* u = rhi->nextResourceUpdateBatch();
                        u->readBackTexture(QRhiReadbackDescription(colorTex.get()), &rb);
                        rc.commandBuffer()->resourceUpdate(u);
                        rc.endFrame();
                        rhi->finish();
                        if (done && rb.data.size() >= kSize.width() * kSize.height() * 4) {
                            pixels = rb.data;
                        }
                    }
                    QVERIFY(pixels.size() >= kSize.width() * kSize.height() * 4);
                    const auto* p = reinterpret_cast<const uint8_t*>(pixels.constData());
                    const int leftOff = (90 * kSize.width() + 60) * 4;
                    const int rightOff = (90 * kSize.width() + 260) * 4;
                    const int leftLum = (p[leftOff] + p[leftOff + 1] + p[leftOff + 2]) / 3;
                    const int rightLum = (p[rightOff] + p[rightOff + 1] + p[rightOff + 2]) / 3;
                    QVERIFY2(rightLum >= 200 && leftLum >= 40 && rightLum > leftLum + 60,
                             qPrintable(QStringLiteral("GPU P010 PQ expected bright right > dark left, got left=%1 right=%2")
                                            .arg(leftLum)
                                            .arg(rightLum)));
                    // 中性灰无色偏（Cb=Cr=512）
                    QVERIFY2(std::abs(int(p[rightOff]) - int(p[rightOff + 1])) <= 12 &&
                                 std::abs(int(p[rightOff + 1]) - int(p[rightOff + 2])) <= 12,
                             qPrintable(QStringLiteral("GPU P010 chroma shift RGB=(%1,%2,%3)")
                                            .arg(p[rightOff])
                                            .arg(p[rightOff + 1])
                                            .arg(p[rightOff + 2])));

                    player.prepareForSwitch();
                    player.setParentItem(nullptr);
                    rc.invalidate();
                }
            }
        }
#endif

        // 4. 端到端入库 + HDR 视频元数据持久化 + 默认 UltraHDR JPG 截帧入库（含血缘与真实 >203 nits 高光往返）
        const QString libDir = m_tmp.filePath(QStringLiteral("hdr-video-lib"));
        QVERIFY(QDir().mkpath(libDir));
        const QString dbPath = QDir(libDir).filePath(QStringLiteral("library.db"));
        qputenv("MIAOPIC_LIBRARY_DB", dbPath.toUtf8());

        miaopic::AppCoordinator coordinator;
        miaopic::AppCoordinator::Options opts;
        opts.disableBackgroundPregen = true;
        opts.disableSystemTray = true;
        opts.disableAutoUpdateCheck = true;
        opts.customConfigDir = m_tmp.filePath(QStringLiteral("cfg-hdr"));
        auto* guiApp = qobject_cast<QGuiApplication*>(QCoreApplication::instance());
        QVERIFY(guiApp != nullptr);
        coordinator.initialize(*guiApp, miaopic::FontLoadSummary{}, opts);
        QTRY_VERIFY_WITH_TIMEOUT(coordinator.library().libraryOpen(), 5000);

        QSignalSpy impSpy(&coordinator.importCtrl(), &miaopic::ImportController::importCompleted);
        coordinator.importCtrl().importPaths({pqPath}, QStringLiteral("managed"), QString());
        QTRY_VERIFY_WITH_TIMEOUT(impSpy.count() >= 1, 10000);
        QTRY_VERIFY_WITH_TIMEOUT(coordinator.library().currentAssetCount() >= 1, 5000);

        const QVariantMap videoCard = coordinator.library().assetAt(0);
        const QString videoAssetId = videoCard.value(QStringLiteral("id")).toString();
        QVERIFY(!videoAssetId.isEmpty());
        QCOMPARE(videoCard.value(QStringLiteral("isVideo")).toBool(), true);

        coordinator.organize().loadAssetDetail(videoAssetId);
        QTRY_VERIFY_WITH_TIMEOUT(
            coordinator.organize().activeDetail().value(QStringLiteral("id")).toString() ==
                videoAssetId,
            4000);
        const QVariantMap videoDetail = coordinator.organize().activeDetail();
        QCOMPARE(videoDetail.value(QStringLiteral("hdrType")).toString(), QStringLiteral("pq"));
        QCOMPARE(videoDetail.value(QStringLiteral("bitDepth")).toInt(), 10);

        // 打开视频并执行默认「截 HDR 帧」入库（自动输出 UltraHDR JPG）
        miaopic::VideoPlayerItem player;
        player.setAutoPlay(false);
        player.setMuted(true);
        player.setActive(true);
        player.setSourcePath(videoCard.value(QStringLiteral("absPath")).toString());
        QTRY_VERIFY_WITH_TIMEOUT(player.hasFrame() && player.isHdrVideo(), 6000);

        const int beforeImp = impSpy.count();
        player.captureToLibrary(videoAssetId, videoCard.value(QStringLiteral("fileName")).toString(),
                                QString(), false, false, 0, QStringLiteral("auto"));
        QTRY_VERIFY_WITH_TIMEOUT(impSpy.count() > beforeImp, 10000);
        QTRY_VERIFY_WITH_TIMEOUT(coordinator.library().countAll() >= 2, 5000);

        QString capturedId;
        QString capturedAbsPath;
        QTRY_VERIFY_WITH_TIMEOUT(([&]() {
            for (int i = 0; i < coordinator.library().currentAssetCount(); ++i) {
                const QVariantMap m = coordinator.library().assetAt(i);
                if (m.value(QStringLiteral("id")).toString() != videoAssetId) {
                    capturedId = m.value(QStringLiteral("id")).toString();
                    capturedAbsPath = m.value(QStringLiteral("absPath")).toString();
                    return !capturedId.isEmpty();
                }
            }
            return false;
        })(), 5000);
        QCOMPARE(coordinator.library().currentAssetCount(), 1);
        QCOMPARE(coordinator.library().assetById(capturedId).value(QStringLiteral("ext")).toString(),
                 QStringLiteral("JPG"));
        QVERIFY(!capturedId.isEmpty() && QFileInfo::exists(capturedAbsPath));

        coordinator.organize().loadAssetDetail(capturedId);
        QTRY_VERIFY_WITH_TIMEOUT(
            coordinator.organize().activeDetail().value(QStringLiteral("id")).toString() ==
                capturedId,
            4000);
        const QVariantMap capDetail = coordinator.organize().activeDetail();
        QCOMPARE(capDetail.value(QStringLiteral("hdrType")).toString(), QStringLiteral("gain_map"));
        const QVariantMap capStack = capDetail.value(QStringLiteral("stack")).toMap();
        QCOMPARE(capStack.value(QStringLiteral("kind")).toString(), QStringLiteral("lineage"));
        QVERIFY(capStack.value(QStringLiteral("itemCount")).toInt() >= 2);

        // 回读刚入库的 UltraHDR JPG，验证双纹理 GainMap 与线性 HDR 高光重建（右半区 ~1000 nits > 2.5x scRGB = >500 nits）
        const QByteArray capPathUtf8 = QDir::toNativeSeparators(capturedAbsPath).toUtf8();
        MiaoFfiHdrImageResult hdrDecoded =
            miaopic_media_resolve_hdr_preview(capPathUtf8.constData(), 0u, false);
        QVERIFY2(hdrDecoded.status.code == MiaoFfiErrorCode_Ok, "入库的 UltraHDR JPG 应能由 HDR 预览管线无损线性解码");
        QCOMPARE(hdrDecoded.is_hdr, true);
        QCOMPARE(hdrDecoded.width, 320u);
        QCOMPARE(hdrDecoded.height, 180u);
        float rightLin = 0.0f;
        float leftLin = 0.0f;
        if (hdrDecoded.has_gain_map_dual) {
            QVERIFY(hdrDecoded.base_rgba8_ptr != nullptr && hdrDecoded.gainmap_rgba8_ptr != nullptr);
            QVERIFY(hdrDecoded.gainmap_width > 0u && hdrDecoded.gainmap_height > 0u);
            auto srgbToLin = [](uint8_t v) {
                const float c = static_cast<float>(v) / 255.0f;
                return (c <= 0.04045f) ? (c / 12.92f) : std::pow((c + 0.055f) / 1.055f, 2.4f);
            };
            auto reconstructPx = [&](uint32_t x, uint32_t y) {
                const size_t bi = (static_cast<size_t>(y) * hdrDecoded.width + x) * 4u;
                const uint32_t gx = std::min(hdrDecoded.gainmap_width - 1u,
                                             (x * hdrDecoded.gainmap_width) / hdrDecoded.width);
                const uint32_t gy = std::min(hdrDecoded.gainmap_height - 1u,
                                             (y * hdrDecoded.gainmap_height) / hdrDecoded.height);
                const size_t gi = (static_cast<size_t>(gy) * hdrDecoded.gainmap_width + gx) * 4u;
                const float baseLin = srgbToLin(hdrDecoded.base_rgba8_ptr[bi]);
                const float gNorm = static_cast<float>(hdrDecoded.gainmap_rgba8_ptr[gi]) / 255.0f;
                const float invGamma = 1.0f / std::max(hdrDecoded.gain_map_gamma[0], 1e-4f);
                const float logGain =
                    hdrDecoded.gain_map_min[0] +
                    (hdrDecoded.gain_map_max[0] - hdrDecoded.gain_map_min[0]) *
                        std::pow(gNorm, invGamma);
                return (baseLin + hdrDecoded.gain_map_offset_sdr[0]) * std::exp2(logGain) -
                       hdrDecoded.gain_map_offset_hdr[0];
            };
            rightLin = reconstructPx(260u, 90u);
            leftLin = reconstructPx(60u, 90u);
        } else {
            QVERIFY(hdrDecoded.rgba16f_ptr != nullptr);
            rightLin = halfBitsToFloat(hdrDecoded.rgba16f_ptr[(90u * hdrDecoded.width + 260u) * 4u]);
            leftLin = halfBitsToFloat(hdrDecoded.rgba16f_ptr[(90u * hdrDecoded.width + 60u) * 4u]);
        }
        miaopic_ffi_hdr_image_result_free(hdrDecoded);
        QVERIFY2(rightLin > 2.5f && rightLin > leftLin * 4.0f,
                 qPrintable(QStringLiteral("UltraHDR JPG 截帧线性高光不足：left=%1 right=%2 (期望 right>2.5)")
                                .arg(leftLin)
                                .arg(rightLin)));

        // 同时验证另存 OpenEXR 16-bit HDR 文件可直通线性 RGBA16F 解码且保留 >2.5x scRGB 高光
        const QString outExr = m_tmp.filePath(QStringLiteral("saved_hdr_frame.exr"));
        player.saveCurrentFrameToFile(QUrl::fromLocalFile(outExr), false, false, 0,
                                      QStringLiteral("exr"));
        QTRY_VERIFY_WITH_TIMEOUT(QFileInfo::exists(outExr) && QFileInfo(outExr).size() > 128, 6000);
        const QByteArray exrPathUtf8 = QDir::toNativeSeparators(outExr).toUtf8();
        MiaoFfiHdrImageResult exrDecoded =
            miaopic_media_resolve_hdr_preview(exrPathUtf8.constData(), 0u, false);
        QVERIFY2(exrDecoded.status.code == MiaoFfiErrorCode_Ok && exrDecoded.is_hdr &&
                     !exrDecoded.has_gain_map_dual && exrDecoded.rgba16f_ptr != nullptr,
                 "另存的 OpenEXR 16-bit 帧应能直接解码为线性 RGBA16F");
        const float exrRight =
            halfBitsToFloat(exrDecoded.rgba16f_ptr[(90u * exrDecoded.width + 260u) * 4u]);
        const float exrLeft =
            halfBitsToFloat(exrDecoded.rgba16f_ptr[(90u * exrDecoded.width + 60u) * 4u]);
        miaopic_ffi_hdr_image_result_free(exrDecoded);
        QVERIFY2(exrRight > 3.5f && exrRight > exrLeft * 10.0f,
                 qPrintable(QStringLiteral("OpenEXR 线性辐射亮度异常：left=%1 right=%2")
                                .arg(exrLeft)
                                .arg(exrRight)));

        player.prepareForSwitch();
        coordinator.teardown();
        qunsetenv("MIAOPIC_LIBRARY_DB");
    }

private:
    QTemporaryDir m_tmp;
    QString m_videoPath;
};

QTEST_MAIN(VideoPlaybackTest)
#include "VideoPlaybackTest.moc"
