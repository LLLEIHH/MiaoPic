#pragma once

#include <QObject>
#include <QQmlEngine>
#include <QString>

#include "bridge/BridgeDispatcher.h"
#include "bridge/EngineHandle.h"

namespace miaopic {

/// 引擎基础健康检查控制器（QML 单例）。
///
/// 仅负责将 QML 动作转发给 Rust `miaopic-ffi` 并暴露只读响应属性，不含业务逻辑。
class EngineController : public QObject {
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

    Q_PROPERTY(bool ready READ ready NOTIFY readyChanged)
    Q_PROPERTY(bool busy READ busy NOTIFY busyChanged)
    Q_PROPERTY(QString ffiVersion READ ffiVersion CONSTANT)
    Q_PROPERTY(QString lastStatus READ lastStatus NOTIFY pingStateChanged)
    Q_PROPERTY(QString lastEngine READ lastEngine NOTIFY pingStateChanged)
    Q_PROPERTY(QString lastVersion READ lastVersion NOTIFY pingStateChanged)
    Q_PROPERTY(QString lastRuntime READ lastRuntime NOTIFY pingStateChanged)
    Q_PROPERTY(QString lastEcho READ lastEcho NOTIFY pingStateChanged)
    Q_PROPERTY(double lastWaitedMs READ lastWaitedMs NOTIFY pingStateChanged)
    Q_PROPERTY(qint64 lastPid READ lastPid NOTIFY pingStateChanged)
    Q_PROPERTY(QString lastErrorCode READ lastErrorCode NOTIFY pingStateChanged)
    Q_PROPERTY(QString lastErrorMessage READ lastErrorMessage NOTIFY pingStateChanged)
    Q_PROPERTY(int pingCount READ pingCount NOTIFY pingStateChanged)

public:
    // 禁止默认构造，强制 Qt 6 QML_SINGLETON 走 `create(QQmlEngine*, QJSEngine*)` 工厂方法
    explicit EngineController(QObject* parent);
    ~EngineController() override;

    static void setSingletonInstance(EngineController* instance);
    static EngineController* create(QQmlEngine* qmlEngine, QJSEngine* jsEngine);

    /// 初始化 Rust 引擎句柄。
    bool initialize();

    /// 优雅关闭 Rust 运行时并清理挂起回调（应在 `aboutToQuit` 调用）。
    void shutdown();

    /// 向 Rust Tokio 线程池派发异步心跳。
    Q_INVOKABLE void ping(const QString& message, int waitMs = 120);

    [[nodiscard]] bool ready() const noexcept { return m_ready; }
    [[nodiscard]] bool busy() const noexcept { return m_busy; }
    [[nodiscard]] QString ffiVersion() const { return EngineHandle::ffiVersion(); }
    [[nodiscard]] QString lastStatus() const { return m_lastStatus; }
    [[nodiscard]] QString lastEngine() const { return m_lastEngine; }
    [[nodiscard]] QString lastVersion() const { return m_lastVersion; }
    [[nodiscard]] QString lastRuntime() const { return m_lastRuntime; }
    [[nodiscard]] QString lastEcho() const { return m_lastEcho; }
    [[nodiscard]] double lastWaitedMs() const noexcept { return m_lastWaitedMs; }
    [[nodiscard]] qint64 lastPid() const noexcept { return m_lastPid; }
    [[nodiscard]] QString lastErrorCode() const { return m_lastErrorCode; }
    [[nodiscard]] QString lastErrorMessage() const { return m_lastErrorMessage; }
    [[nodiscard]] int pingCount() const noexcept { return m_pingCount; }
    [[nodiscard]] EngineHandle& engineHandle() noexcept { return m_engine; }
    [[nodiscard]] BridgeDispatcher& dispatcher() noexcept { return m_dispatcher; }

signals:
    void readyChanged();
    void busyChanged();
    void pingStateChanged();
    void pingSucceeded(const QString& engine, const QString& runtime, double waitedMs,
                       const QString& echo);
    void pingFailed(const QString& code, const QString& message);

private:
    void handlePingResponse(const FfiCallResult& result);
    void setBusy(bool value);

    // 声明顺序重要：`m_engine` 必须后构造、先析构，确保 Tokio 线程全部退出后再销毁 `m_dispatcher`。
    BridgeDispatcher m_dispatcher;
    EngineHandle m_engine;

    bool m_ready = false;
    bool m_busy = false;
    int m_inFlight = 0;
    int m_pingCount = 0;

    QString m_lastStatus = QStringLiteral("未检测");
    QString m_lastEngine;
    QString m_lastVersion;
    QString m_lastRuntime;
    QString m_lastEcho;
    double m_lastWaitedMs = 0.0;
    qint64 m_lastPid = 0;
    QString m_lastErrorCode;
    QString m_lastErrorMessage;

    static EngineController* s_instance;
};

}  // namespace miaopic
