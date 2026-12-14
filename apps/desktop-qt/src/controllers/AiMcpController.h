#pragma once

#include <QJsonObject>
#include <QObject>
#include <QQmlEngine>
#include <QString>
#include <QStringList>
#include <QVariantList>
#include <QVariantMap>

#include "controllers/ControllerCommon.h"

namespace miaopic {

class AppShellController;
class BoardController;
class EngineController;
class LibraryController;
class OrganizeController;

/// MiaoPic v3 内置 AI 模型配置中心 & 混合形态 MCP Server 控制器（QML 单例）。
///
/// 职责：
/// 1. 全局 AI Provider 配置（DPAPI 加密凭证）与能力槽位路由；
/// 2. 桌面内嵌本地 Streamable HTTP MCP Server 启停、令牌轮换与客户端一键配置复制；
/// 3. 实时同步桌面选区/活动目录/活动白板至 Rust MCP 状态，接收 `mcp.library_mutated` 定向刷新 Qt UI；
/// 4. 承接高危操作弹窗确认（`agent.confirm_required`）与 AI/MCP 批次操作历史一键撤销。
class AiMcpController : public QObject {
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

    Q_PROPERTY(QVariantList providers READ providers NOTIFY configChanged)
    Q_PROPERTY(QVariantMap slotsConfig READ slotsConfig NOTIFY configChanged)
    Q_PROPERTY(QVariantMap limitsConfig READ limitsConfig NOTIFY configChanged)
    Q_PROPERTY(bool mcpRunning READ mcpRunning NOTIFY mcpStateChanged)
    Q_PROPERTY(bool mcpAutoStart READ mcpAutoStart NOTIFY configChanged)
    Q_PROPERTY(int mcpPort READ mcpPort NOTIFY mcpStateChanged)
    Q_PROPERTY(QString mcpEndpoint READ mcpEndpoint NOTIFY mcpStateChanged)
    Q_PROPERTY(QString mcpToken READ mcpToken NOTIFY mcpStateChanged)
    Q_PROPERTY(QVariantMap mcpPermissions READ mcpPermissions NOTIFY configChanged)
    Q_PROPERTY(QString mcpBridgePath READ mcpBridgePath CONSTANT)
    Q_PROPERTY(bool testingProvider READ testingProvider NOTIFY testStateChanged)
    Q_PROPERTY(QString lastTestSummary READ lastTestSummary NOTIFY testStateChanged)
    Q_PROPERTY(bool lastTestOk READ lastTestOk NOTIFY testStateChanged)
    Q_PROPERTY(QVariantList actionBatches READ actionBatches NOTIFY batchesChanged)
    Q_PROPERTY(bool confirmOpen READ confirmOpen NOTIFY confirmChanged)
    Q_PROPERTY(QVariantMap pendingConfirm READ pendingConfirm NOTIFY confirmChanged)

    // M2: 内置 AI 对话侧边栏、VLM 批量任务、语义索引与自然语言检索
    Q_PROPERTY(bool chatSidebarOpen READ chatSidebarOpen WRITE setChatSidebarOpen NOTIFY chatSidebarOpenChanged)
    Q_PROPERTY(QVariantList chatSessions READ chatSessions NOTIFY chatStateChanged)
    Q_PROPERTY(QString activeSessionId READ activeSessionId NOTIFY chatStateChanged)
    Q_PROPERTY(QVariantList chatMessages READ chatMessages NOTIFY chatStateChanged)
    Q_PROPERTY(bool chatBusy READ chatBusy NOTIFY chatBusyChanged)
    Q_PROPERTY(QString chatStatusText READ chatStatusText NOTIFY chatBusyChanged)
    Q_PROPERTY(bool aiTaskRunning READ aiTaskRunning NOTIFY aiTaskChanged)
    Q_PROPERTY(QString aiTaskLabel READ aiTaskLabel NOTIFY aiTaskChanged)
    Q_PROPERTY(int aiTaskDone READ aiTaskDone NOTIFY aiTaskChanged)
    Q_PROPERTY(int aiTaskTotal READ aiTaskTotal NOTIFY aiTaskChanged)
    Q_PROPERTY(QString aiTaskCurrentItem READ aiTaskCurrentItem NOTIFY aiTaskChanged)
    Q_PROPERTY(QVariantMap semanticStats READ semanticStats NOTIFY semanticStatsChanged)
    Q_PROPERTY(bool nlSearching READ nlSearching NOTIFY nlSearchChanged)
    Q_PROPERTY(QVariantMap lastNlSearch READ lastNlSearch NOTIFY nlSearchChanged)

    // M3: ComfyUI 工作流模板、统一生图/修图与外部 MCP Client
    Q_PROPERTY(QVariantList comfyTemplates READ comfyTemplates NOTIFY comfyChanged)
    Q_PROPERTY(QVariantList externalMcpServers READ externalMcpServers NOTIFY configChanged)
    Q_PROPERTY(bool generatingImage READ generatingImage NOTIFY genStateChanged)

public:
    explicit AiMcpController(QObject* parent);
    ~AiMcpController() override;

    MIAOPIC_QML_SINGLETON(AiMcpController);

    void initialize(EngineController* engineCtrl, LibraryController* libraryCtrl,
                    OrganizeController* organizeCtrl, BoardController* boardCtrl,
                    AppShellController* shellCtrl, const QString& customConfigDir = QString());

    void shutdown();

    Q_INVOKABLE void loadConfig();
    Q_INVOKABLE void saveProvider(const QString& providerId, const QString& name,
                                  const QString& protocol, const QString& baseUrl,
                                  const QString& defaultModel, bool enabled,
                                  const QString& newApiKey = QString());
    Q_INVOKABLE void addProvider(const QString& name, const QString& protocol,
                                 const QString& baseUrl, const QString& defaultModel);
    Q_INVOKABLE void removeProvider(const QString& providerId);
    Q_INVOKABLE void clearProviderApiKey(const QString& providerId);
    Q_INVOKABLE void setSlotBinding(const QString& slotKey, const QString& providerId,
                                    const QString& model, int maxImageEdge = 1024);
    Q_INVOKABLE void setBatchConfirmThreshold(int threshold);
    Q_INVOKABLE void testProvider(const QString& providerId);

    Q_INVOKABLE void startMcpServer();
    Q_INVOKABLE void stopMcpServer();
    Q_INVOKABLE void rotateMcpToken();
    Q_INVOKABLE void updateMcpSettings(int port, bool autoStart, const QVariantMap& permissions);
    Q_INVOKABLE QString buildHttpMcpSnippet() const;
    Q_INVOKABLE QString buildStdioMcpSnippet() const;
    Q_INVOKABLE void copyHttpMcpConfig();
    Q_INVOKABLE void copyStdioMcpConfig();

    Q_INVOKABLE void syncUiSelection(const QString& activeView, const QStringList& selectedAssetIds);
    Q_INVOKABLE void refreshBatches();
    Q_INVOKABLE void undoBatch(const QString& batchId);
    Q_INVOKABLE void resolveConfirm(bool approved);

    // M2 方法
    Q_INVOKABLE void setChatSidebarOpen(bool open);
    Q_INVOKABLE void toggleChatSidebar() { setChatSidebarOpen(!m_chatSidebarOpen); }
    Q_INVOKABLE void refreshChatSessions();
    Q_INVOKABLE void createChatSession(const QString& title = QString());
    Q_INVOKABLE void selectChatSession(const QString& sessionId);
    Q_INVOKABLE void deleteChatSession(const QString& sessionId);
    Q_INVOKABLE void sendChatMessage(const QString& text, bool attachImages = false);
    Q_INVOKABLE void runVisionBatch(const QString& mode, const QStringList& assetIds);
    Q_INVOKABLE void buildSemanticIndex(const QStringList& assetIds = QStringList());
    Q_INVOKABLE void refreshSemanticStats();
    Q_INVOKABLE void cancelAiTask();
    Q_INVOKABLE void runNlSearch(const QString& naturalQuery);
    Q_INVOKABLE void clearNlSearchBanner();

    // M3 方法
    Q_INVOKABLE void refreshComfyTemplates();
    Q_INVOKABLE void importComfyTemplate(const QString& name, const QString& category,
                                         const QString& description, const QString& workflowJsonText);
    Q_INVOKABLE void deleteComfyTemplate(const QString& templateId);
    Q_INVOKABLE void generateImage(const QString& provider, const QString& workflowId,
                                   const QString& prompt, const QString& negativePrompt,
                                   const QStringList& referenceAssetIds, bool placeOnCurrentBoard);
    Q_INVOKABLE void saveExternalMcpServer(const QString& id, const QString& name,
                                           const QString& transport, const QString& endpoint,
                                           const QString& command, const QString& argsText,
                                           bool enabled, const QString& authToken = QString());
    Q_INVOKABLE void deleteExternalMcpServer(const QString& serverId);
    Q_INVOKABLE void testExternalMcpServer(const QString& serverId);

    [[nodiscard]] QVariantList providers() const { return m_providers; }
    [[nodiscard]] QVariantMap slotsConfig() const { return m_slotsConfig; }
    [[nodiscard]] QVariantMap limitsConfig() const { return m_limitsConfig; }
    [[nodiscard]] bool mcpRunning() const noexcept { return m_mcpRunning; }
    [[nodiscard]] bool mcpAutoStart() const noexcept { return m_mcpAutoStart; }
    [[nodiscard]] int mcpPort() const noexcept { return m_mcpPort; }
    [[nodiscard]] QString mcpEndpoint() const { return m_mcpEndpoint; }
    [[nodiscard]] QString mcpToken() const { return m_mcpToken; }
    [[nodiscard]] QVariantMap mcpPermissions() const { return m_mcpPermissions; }
    [[nodiscard]] QString mcpBridgePath() const { return m_mcpBridgePath; }
    [[nodiscard]] bool testingProvider() const noexcept { return m_testingProvider; }
    [[nodiscard]] QString lastTestSummary() const { return m_lastTestSummary; }
    [[nodiscard]] bool lastTestOk() const noexcept { return m_lastTestOk; }
    [[nodiscard]] QVariantList actionBatches() const { return m_actionBatches; }
    [[nodiscard]] bool confirmOpen() const noexcept { return m_confirmOpen; }
    [[nodiscard]] QVariantMap pendingConfirm() const { return m_pendingConfirm; }
    [[nodiscard]] bool chatSidebarOpen() const noexcept { return m_chatSidebarOpen; }
    [[nodiscard]] QVariantList chatSessions() const { return m_chatSessions; }
    [[nodiscard]] QString activeSessionId() const { return m_activeSessionId; }
    [[nodiscard]] QVariantList chatMessages() const { return m_chatMessages; }
    [[nodiscard]] bool chatBusy() const noexcept { return m_chatBusy; }
    [[nodiscard]] QString chatStatusText() const { return m_chatStatusText; }
    [[nodiscard]] bool aiTaskRunning() const noexcept { return m_aiTaskRunning; }
    [[nodiscard]] QString aiTaskLabel() const { return m_aiTaskLabel; }
    [[nodiscard]] int aiTaskDone() const noexcept { return m_aiTaskDone; }
    [[nodiscard]] int aiTaskTotal() const noexcept { return m_aiTaskTotal; }
    [[nodiscard]] QString aiTaskCurrentItem() const { return m_aiTaskCurrentItem; }
    [[nodiscard]] QVariantMap semanticStats() const { return m_semanticStats; }
    [[nodiscard]] bool nlSearching() const noexcept { return m_nlSearching; }
    [[nodiscard]] QVariantMap lastNlSearch() const { return m_lastNlSearch; }
    [[nodiscard]] QVariantList comfyTemplates() const { return m_comfyTemplates; }
    [[nodiscard]] QVariantList externalMcpServers() const { return m_externalMcpServers; }
    [[nodiscard]] bool generatingImage() const noexcept { return m_generatingImage; }

signals:
    void configChanged();
    void mcpStateChanged();
    void testStateChanged();
    void batchesChanged();
    void confirmChanged();
    void chatSidebarOpenChanged();
    void chatStateChanged();
    void chatBusyChanged();
    void aiTaskChanged();
    void semanticStatsChanged();
    void nlSearchChanged();
    void comfyChanged();
    void genStateChanged();

private:
    static void onRustEvent(const char* eventType, const char* payloadJson, void* userData);
    void handleRustEventOnGuiThread(const QString& eventType, const QByteArray& payloadUtf8);
    void applyLoadedPayload(const QJsonObject& obj);
    void persistCurrentConfig();
    void pushUiContextToRust();
    void showToast(const QString& message, const QString& tone = QStringLiteral("info"));

    EngineController* m_engine = nullptr;
    LibraryController* m_library = nullptr;
    OrganizeController* m_organize = nullptr;
    BoardController* m_board = nullptr;
    AppShellController* m_shell = nullptr;

    QString m_configDir;
    QString m_mcpBridgePath;
    QJsonObject m_rawConfig;

    QVariantList m_providers;
    QVariantMap m_slotsConfig;
    QVariantMap m_limitsConfig;
    QVariantMap m_mcpPermissions;
    bool m_mcpAutoStart = false;
    bool m_mcpRunning = false;
    int m_mcpPort = 47821;
    QString m_mcpEndpoint;
    QString m_mcpToken;

    bool m_testingProvider = false;
    QString m_lastTestSummary;
    bool m_lastTestOk = false;

    QVariantList m_actionBatches;
    bool m_confirmOpen = false;
    QVariantMap m_pendingConfirm;

    void sendChatToSession(const QString& sessionId, const QString& text, bool attachImages);
    void loadSessionMessages(const QString& sessionId);

    QString m_activeView = QStringLiteral("gallery");
    QStringList m_selectedAssetIds;
    bool m_autoStartApplied = false;

    bool m_chatSidebarOpen = false;
    QVariantList m_chatSessions;
    QString m_activeSessionId;
    QVariantList m_chatMessages;
    bool m_chatBusy = false;
    QString m_chatStatusText;

    bool m_aiTaskRunning = false;
    QString m_aiTaskLabel;
    int m_aiTaskDone = 0;
    int m_aiTaskTotal = 0;
    QString m_aiTaskCurrentItem;

    QVariantMap m_semanticStats;
    bool m_nlSearching = false;
    QVariantMap m_lastNlSearch;

    QVariantList m_comfyTemplates;
    QVariantList m_externalMcpServers;
    bool m_generatingImage = false;
};

}  // namespace miaopic
