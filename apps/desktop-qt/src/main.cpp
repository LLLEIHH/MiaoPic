#include <QDebug>
#include <QDir>
#include <QElapsedTimer>
#include <QGuiApplication>
#include <QIcon>
#include <QQmlApplicationEngine>
#include <QQuickStyle>
#include <QQuickWindow>
#include <QTimer>

#include "app/AppCoordinator.h"
#include "platform/FontLoader.h"

int main(int argc, char* argv[]) {
    QElapsedTimer startupTimer;
    startupTimer.start();

#ifdef Q_OS_WIN
    // 1. 强制使用 FreeType 字体后端：执行 Sarasa UI SC 内置 TrueType Hinting（v40 灰度微调），
    //    同时彻底消除 Windows DirectWrite ClearType RGB 亚像素彩边
    if (qEnvironmentVariableIsEmpty("QT_QPA_PLATFORM")) {
        qputenv("QT_QPA_PLATFORM", "windows:fontengine=freetype");
    }
#endif

    // 2. Windows 多屏异构 DPI 严格 1:1 透传（保持 125% / 150% 精确缩放，不做整数取整）
    QGuiApplication::setHighDpiScaleFactorRoundingPolicy(
        Qt::HighDpiScaleFactorRoundingPolicy::PassThrough);

    QGuiApplication app(argc, argv);
    app.setOrganizationName(QStringLiteral("MiaoPic"));
    app.setApplicationName(QStringLiteral("MiaoPic"));
    app.setApplicationVersion(QStringLiteral("3.0.0"));

    // 3. 全局使用原生光栅化（FreeType 灰度抗锯齿 + TrueType 原生微调），杜绝小号中文 SDF 发糊粘连与彩边
    QQuickWindow::setTextRenderType(QQuickWindow::NativeTextRendering);

    const QIcon appIcon = miaopic::AppCoordinator::loadAppIcon();
    if (!appIcon.isNull()) {
        app.setWindowIcon(appIcon);
    }

    // 锁定 Basic 样式以支持全自定义 0 饱和度中性灰控件，杜绝原生样式告警
    QQuickStyle::setStyle(QStringLiteral("Basic"));

    // 3. 启动期注册内置更纱黑体 UI 简体中文（Sarasa UI SC）
    const miaopic::FontLoadSummary fonts = miaopic::FontLoader::installApplicationFonts(app);

    // 供打包验收脚本验证洁净环境下冷启动、QML 模块、内置字体与 Rust FFI 心跳的轻量自检模式；
    // 完整 UI 交互烟测已独立剥离至 `MiaoPicSmokeTest` 测试二进制。
    const bool healthCheck = app.arguments().contains(QStringLiteral("--health-check"));
    if (healthCheck && qEnvironmentVariableIsEmpty("MIAOPIC_LIBRARY_DB")) {
        const QString probeDir =
            QDir::temp().filePath(QStringLiteral("miaopic-v3-health-%1").arg(app.applicationPid()));
        qputenv("MIAOPIC_LIBRARY_DB", QDir(probeDir).filePath(QStringLiteral("library.db")).toUtf8());
    }

    miaopic::AppCoordinator coordinator;
    miaopic::AppCoordinator::Options opts;
    opts.disableBackgroundPregen = healthCheck;
    coordinator.initialize(app, fonts, opts);

    QQmlApplicationEngine engine;
    QQuickWindow* mainWindow = coordinator.attachQmlEngine(engine, app, appIcon);

    if (healthCheck) {
        const bool requireBundledFonts =
            app.arguments().contains(QStringLiteral("--require-bundled-fonts"));
        if (mainWindow == nullptr || !coordinator.engine().ready()) {
            return 2;
        }
        if (requireBundledFonts && !fonts.usingBundledPrimary) {
            qCritical() << "[HealthCheck] Bundled Sarasa UI SC font was not loaded from assets/fonts!";
            return 6;
        }
        const double coldStartMs = static_cast<double>(startupTimer.nsecsElapsed()) / 1'000'000.0;
        qInfo().noquote()
            << QStringLiteral("[HealthCheck] coldStart=%1ms, uiFont=%2, bundledFont=%3 (%4), db=%5")
                   .arg(coldStartMs, 0, 'f', 1)
                   .arg(coordinator.appShell().uiFontFamily())
                   .arg(fonts.usingBundledPrimary ? 1 : 0)
                   .arg(fonts.bundledFileName.isEmpty() ? QStringLiteral("fallback")
                                                        : fonts.bundledFileName)
                   .arg(coordinator.library().currentDbPath());

        QObject::connect(&coordinator.engine(), &miaopic::EngineController::pingSucceeded, &app,
                         []() { QCoreApplication::exit(0); });
        QObject::connect(&coordinator.engine(), &miaopic::EngineController::pingFailed, &app,
                         []() { QCoreApplication::exit(3); });
        QTimer::singleShot(5000, &app, []() { QCoreApplication::exit(4); });
        QTimer::singleShot(0, &coordinator.engine(), [&coordinator]() {
            coordinator.engine().ping(QStringLiteral("health-check"), 50);
        });
    }

    return app.exec();
}
