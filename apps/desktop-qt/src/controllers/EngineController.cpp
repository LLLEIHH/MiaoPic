#include "controllers/EngineController.h"

#include <QJsonDocument>
#include <QJsonObject>
#include <QJSEngine>

#include <type_traits>

namespace miaopic {

static_assert(!std::is_default_constructible_v<EngineController>,
              "QML_SINGLETON 必须不可默认构造，确保 Qt 6 调用 create() 而非静默 new 新实例");

EngineController* EngineController::s_instance = nullptr;

EngineController::EngineController(QObject* parent) : QObject(parent), m_dispatcher(this) {}

EngineController::~EngineController() {
    shutdown();
}

void EngineController::setSingletonInstance(EngineController* instance) {
    s_instance = instance;
}

EngineController* EngineController::create(QQmlEngine* qmlEngine, QJSEngine* jsEngine) {
    Q_UNUSED(qmlEngine);
    Q_UNUSED(jsEngine);
    Q_ASSERT(s_instance != nullptr);
    QJSEngine::setObjectOwnership(s_instance, QJSEngine::CppOwnership);
    return s_instance;
}

bool EngineController::initialize() {
    if (m_ready) {
        return true;
    }

    const FfiCallResult res = m_engine.initialize();
    if (!res.isOk()) {
        m_lastStatus = QStringLiteral("初始化失败");
        m_lastErrorCode = res.codeStr;
        m_lastErrorMessage = res.message;
        emit pingStateChanged();
        return false;
    }

    m_ready = true;
    m_lastStatus = QStringLiteral("引擎已就绪");
    m_lastErrorCode.clear();
    m_lastErrorMessage.clear();
    emit readyChanged();
    emit pingStateChanged();
    return true;
}

void EngineController::shutdown() {
    m_engine.shutdown();
    m_dispatcher.clearPending();
    m_inFlight = 0;
    setBusy(false);
    if (m_ready) {
        m_ready = false;
        emit readyChanged();
    }
}

void EngineController::ping(const QString& message, int waitMs) {
    if (!m_engine.isValid()) {
        m_lastStatus = QStringLiteral("引擎未初始化");
        m_lastErrorCode = QStringLiteral("ERR_INVALID_ARGS");
        m_lastErrorMessage = QStringLiteral("引擎句柄尚未初始化");
        emit pingStateChanged();
        emit pingFailed(m_lastErrorCode, m_lastErrorMessage);
        return;
    }

    const uint32_t clampedWait = waitMs < 0 ? 0U : static_cast<uint32_t>(waitMs);
    const QByteArray utf8Msg = message.toUtf8();

    ++m_inFlight;
    setBusy(true);
    m_lastStatus = QStringLiteral("异步心跳执行中...");
    emit pingStateChanged();

    const uint64_t requestId = m_dispatcher.registerRequest(
        this, [this](const FfiCallResult& result) { handlePingResponse(result); });

    const FfiCallResult submitRes = FfiCallResult::takeRaw(miaopic_engine_ping_async(
        m_engine.raw(), requestId, utf8Msg.constData(), clampedWait,
        &BridgeDispatcher::onAsyncResult, &m_dispatcher));

    if (!submitRes.isOk()) {
        m_dispatcher.cancelRequest(requestId);
        handlePingResponse(submitRes);
    }
}

void EngineController::handlePingResponse(const FfiCallResult& result) {
    if (m_inFlight > 0) {
        --m_inFlight;
    }
    setBusy(m_inFlight > 0);

    if (!result.isOk()) {
        m_lastStatus = QStringLiteral("心跳返回错误");
        m_lastErrorCode = result.codeStr;
        m_lastErrorMessage = result.message;
        emit pingStateChanged();
        emit pingFailed(m_lastErrorCode, m_lastErrorMessage);
        return;
    }

    QJsonParseError parseError{};
    const QJsonDocument doc = QJsonDocument::fromJson(result.payloadJsonUtf8, &parseError);
    if (parseError.error != QJsonParseError::NoError || !doc.isObject()) {
        m_lastStatus = QStringLiteral("响应 JSON 解析失败");
        m_lastErrorCode = QStringLiteral("ERR_UNKNOWN");
        m_lastErrorMessage = parseError.errorString();
        emit pingStateChanged();
        emit pingFailed(m_lastErrorCode, m_lastErrorMessage);
        return;
    }

    const QJsonObject obj = doc.object();
    m_lastEngine = obj.value(QStringLiteral("engine")).toString();
    m_lastVersion = obj.value(QStringLiteral("version")).toString();
    m_lastRuntime = obj.value(QStringLiteral("runtime")).toString();
    m_lastEcho = obj.value(QStringLiteral("echo")).toString();
    m_lastWaitedMs = obj.value(QStringLiteral("waitedMs")).toDouble();
    m_lastPid = obj.value(QStringLiteral("pid")).toInteger();
    m_lastErrorCode.clear();
    m_lastErrorMessage.clear();
    ++m_pingCount;
    m_lastStatus = QStringLiteral("心跳正常（未阻塞主线程）");

    emit pingStateChanged();
    emit pingSucceeded(m_lastEngine, m_lastRuntime, m_lastWaitedMs, m_lastEcho);
}

void EngineController::setBusy(bool value) {
    if (m_busy != value) {
        m_busy = value;
        emit busyChanged();
    }
}

}  // namespace miaopic
