#include <QCoreApplication>
#include <QElapsedTimer>
#include <QSignalSpy>
#include <QTest>
#include <QThread>

#include "controllers/EngineController.h"

class BridgeTest final : public QObject {
    Q_OBJECT

private slots:
    void asyncPingArrivesOnMainThread() {
        miaopic::EngineController controller(nullptr);
        QVERIFY(controller.initialize());
        QVERIFY(controller.ready());
        QVERIFY(!controller.ffiVersion().isEmpty());

        QThread* callbackThread = nullptr;
        QObject::connect(&controller, &miaopic::EngineController::pingSucceeded, &controller,
                         [&callbackThread]() { callbackThread = QThread::currentThread(); });

        QSignalSpy okSpy(&controller, &miaopic::EngineController::pingSucceeded);
        QSignalSpy errSpy(&controller, &miaopic::EngineController::pingFailed);

        controller.ping(QStringLiteral("qt-step-0.1"), 60);
        QVERIFY(controller.busy());

        QVERIFY(okSpy.wait(3000));
        QCOMPARE(okSpy.count(), 1);
        QCOMPARE(errSpy.count(), 0);
        QCOMPARE(callbackThread, QCoreApplication::instance()->thread());
        QVERIFY(!controller.busy());
        QCOMPARE(controller.lastEngine(), QStringLiteral("miaopic-core"));
        QCOMPARE(controller.lastRuntime(), QStringLiteral("tokio"));
        QCOMPARE(controller.lastEcho(), QStringLiteral("qt-step-0.1"));
        QVERIFY(controller.lastWaitedMs() >= 50.0);
        QVERIFY(controller.lastPid() > 0);
        QCOMPARE(controller.pingCount(), 1);

        controller.shutdown();
        QVERIFY(!controller.ready());
    }

    void asyncErrorPropagatesStableCode() {
        miaopic::EngineController controller(nullptr);
        QVERIFY(controller.initialize());

        QSignalSpy okSpy(&controller, &miaopic::EngineController::pingSucceeded);
        QSignalSpy errSpy(&controller, &miaopic::EngineController::pingFailed);

        controller.ping(QStringLiteral("too-long"), 10001);
        QVERIFY(errSpy.wait(3000));
        QCOMPARE(okSpy.count(), 0);
        QCOMPARE(errSpy.count(), 1);
        QCOMPARE(controller.lastErrorCode(), QStringLiteral("ERR_INVALID_ARGS"));
        QVERIFY(!controller.lastErrorMessage().isEmpty());
        QVERIFY(!controller.busy());

        controller.shutdown();
    }

    void shutdownCancelsInFlightPingCleanly() {
        miaopic::EngineController controller(nullptr);
        QVERIFY(controller.initialize());

        controller.ping(QStringLiteral("cancel-on-exit"), 8000);
        QVERIFY(controller.busy());

        QElapsedTimer timer;
        timer.start();
        controller.shutdown();
        QVERIFY2(timer.elapsed() < 1500, "关闭引擎应立即取消在途异步任务");
        QVERIFY(!controller.ready());
        QVERIFY(!controller.busy());
    }
};

QTEST_GUILESS_MAIN(BridgeTest)
#include "BridgeTest.moc"
