#pragma once

#include <QJsonObject>
#include <QObject>
#include <QQmlEngine>
#include <QString>
#include <QStringList>
#include <QTimer>
#include <QVariantList>
#include <QVariantMap>

#include <atomic>
#include <cstdint>

#include "controllers/ControllerCommon.h"

namespace miaopic {

class AppShellController;
class BoardController;
class EngineController;
class LibraryController;
class MediaRegistry;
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

    // M3: ComfyUI 工作流模板、统一生图/修图与外部 MCP Client
    Q_PROPERTY(QVariantList comfyTemplates READ comfyTemplates NOTIFY comfyChanged)
    Q_PROPERTY(QVariantList externalMcpServers READ externalMcpServers NOTIFY configChanged)
    Q_PROPERTY(bool generatingImage READ generatingImage NOTIFY genStateChanged)

    // E1: 自动 AI/C2PA 补扫、版权溯源与素材叠放抽屉
    Q_PROPERTY(bool stackDrawerOpen READ stackDrawerOpen NOTIFY stackDrawerChanged)
    Q_PROPERTY(QVariantMap activeStackDetail READ activeStackDetail NOTIFY stackDrawerChanged)
    Q_PROPERTY(bool aiMetaRescanning READ aiMetaRescanning NOTIFY aiMetaRescanChanged)

    // E2: 独立本地视觉推理 Sidecar、硬件自动档位推荐、显存礼仪与框选局部搜图
    Q_PROPERTY(QVariantMap localAiConfig READ localAiConfig NOTIFY localAiStateChanged)
    Q_PROPERTY(QVariantMap hardwareProfile READ hardwareProfile NOTIFY localAiStateChanged)
    Q_PROPERTY(QVariantMap vramGuardDecision READ vramGuardDecision NOTIFY localAiStateChanged)
    Q_PROPERTY(QVariantMap localWorkerStatus READ localWorkerStatus NOTIFY localAiStateChanged)
    Q_PROPERTY(QVariantList modelPacks READ modelPacks NOTIFY localAiStateChanged)
    Q_PROPERTY(QVariantMap vectorStats READ vectorStats NOTIFY localAiStateChanged)
    Q_PROPERTY(bool cropSearching READ cropSearching NOTIFY cropSearchChanged)
    Q_PROPERTY(QVariantList cropSearchHits READ cropSearchHits NOTIFY cropSearchChanged)
    Q_PROPERTY(QString cropSearchEngine READ cropSearchEngine NOTIFY cropSearchChanged)
    Q_PROPERTY(int cropSearchTotalIndexed READ cropSearchTotalIndexed NOTIFY cropSearchChanged)
    Q_PROPERTY(bool imageSearching READ imageSearching NOTIFY imageSearchChanged)

    // E3: 受控词表审核池、近似废片选优工作室与 MCP 先审后改 Diff 预览
    Q_PROPERTY(QString mcpApprovalMode READ mcpApprovalMode NOTIFY configChanged)
    Q_PROPERTY(QVariantList pendingProposals READ pendingProposals NOTIFY proposalsChanged)
    Q_PROPERTY(int pendingProposalCount READ pendingProposalCount NOTIFY proposalsChanged)
    Q_PROPERTY(bool diffPreviewOpen READ diffPreviewOpen WRITE setDiffPreviewOpen NOTIFY proposalsChanged)
    Q_PROPERTY(QVariantMap activeProposal READ activeProposal NOTIFY proposalsChanged)
    Q_PROPERTY(QVariantList suggestedTags READ suggestedTags NOTIFY suggestedTagsChanged)
    Q_PROPERTY(int suggestedTagCount READ suggestedTagCount NOTIFY suggestedTagsChanged)
    Q_PROPERTY(bool suggestedTagsModalOpen READ suggestedTagsModalOpen WRITE setSuggestedTagsModalOpen NOTIFY suggestedTagsChanged)
    Q_PROPERTY(bool allowAiFreeTags READ allowAiFreeTags NOTIFY suggestedTagsChanged)
    Q_PROPERTY(bool cullingModalOpen READ cullingModalOpen WRITE setCullingModalOpen NOTIFY cullingChanged)
    Q_PROPERTY(bool cullingScanning READ cullingScanning NOTIFY cullingChanged)
    Q_PROPERTY(QVariantList cullingClusters READ cullingClusters NOTIFY cullingChanged)
    Q_PROPERTY(QVariantMap cullingReport READ cullingReport NOTIFY cullingChanged)

    // E4: ReferencePack 多模态参考包、Watch Inbox 外部目录监听与浏览器采集配对
    Q_PROPERTY(QVariantList referencePacks READ referencePacks NOTIFY referencePacksChanged)
    Q_PROPERTY(QVariantMap activeReferencePack READ activeReferencePack NOTIFY referencePacksChanged)
    Q_PROPERTY(bool referencePackModalOpen READ referencePackModalOpen WRITE setReferencePackModalOpen NOTIFY referencePacksChanged)
    Q_PROPERTY(QVariantList watchInboxes READ watchInboxes NOTIFY watchInboxesChanged)
    Q_PROPERTY(QVariantList watchInboxStatuses READ watchInboxStatuses NOTIFY watchInboxesChanged)
    Q_PROPERTY(bool watchInboxModalOpen READ watchInboxModalOpen WRITE setWatchInboxModalOpen NOTIFY watchInboxesChanged)
    Q_PROPERTY(QString ingestToken READ ingestToken NOTIFY mcpStateChanged)
    Q_PROPERTY(QString ingestEndpointBase READ ingestEndpointBase NOTIFY mcpStateChanged)

public:
    explicit AiMcpController(QObject* parent);
    ~AiMcpController() override;

    MIAOPIC_QML_SINGLETON(AiMcpController);

    void initialize(EngineController* engineCtrl, LibraryController* libraryCtrl,
                    OrganizeController* organizeCtrl, BoardController* boardCtrl,
                    AppShellController* shellCtrl, const QString& customConfigDir = QString(),
                    MediaRegistry* mediaRegistry = nullptr);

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
    QString buildHttpMcpSnippet() const;
    QString buildStdioMcpSnippet() const;
    Q_INVOKABLE void copyHttpMcpConfig();
    Q_INVOKABLE void copyStdioMcpConfig();

    Q_INVOKABLE void syncUiSelection(const QString& activeView, const QStringList& selectedAssetIds);
    Q_INVOKABLE void refreshBatches();
    Q_INVOKABLE void undoBatch(const QString& batchId);
    Q_INVOKABLE void resolveConfirm(bool approved);

    // M2 方法
    Q_INVOKABLE void setChatSidebarOpen(bool open);
    Q_INVOKABLE void toggleChatSidebar() { setChatSidebarOpen(!m_chatSidebarOpen); }
    void refreshChatSessions();
    Q_INVOKABLE void createChatSession(const QString& title = QString());
    Q_INVOKABLE void deleteChatSession(const QString& sessionId);
    Q_INVOKABLE void selectChatSession(const QString& sessionId);
    Q_INVOKABLE void sendChatMessage(const QString& text, bool attachImages = false);
    Q_INVOKABLE void runVisionBatch(const QString& mode, const QStringList& assetIds);
    Q_INVOKABLE void buildSemanticIndex(const QStringList& assetIds = QStringList());
    Q_INVOKABLE void refreshSemanticStats();
    Q_INVOKABLE void cancelAiTask();
    Q_INVOKABLE void runNlSearch(const QString& naturalQuery);
    Q_INVOKABLE void cancelNlSearch();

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

    // E1 方法：素材叠放抽屉、版权溯源设置与 AI/C2PA 后台补扫
    Q_INVOKABLE void openStackDrawer(const QString& stackId);
    Q_INVOKABLE void closeStackDrawer();
    Q_INVOKABLE void createStack(const QStringList& assetIds, const QString& title = QString());
    Q_INVOKABLE void dissolveStack(const QString& stackId);
    Q_INVOKABLE void setStackCover(const QString& stackId, const QString& coverAssetId);
    Q_INVOKABLE void renameStack(const QString& stackId, const QString& title);
    Q_INVOKABLE void removeAssetsFromStacks(const QStringList& assetIds);
    Q_INVOKABLE void setAssetProvenance(const QString& assetId, const QString& provenanceType);
    Q_INVOKABLE void rescanAiMetadata(const QStringList& assetIds = QStringList());

    // E2 方法：硬件探测与显存礼仪、两档按需模型包、本地视觉向量索引、本地 OCR 与框选局部搜图
    Q_INVOKABLE void refreshLocalAiStatus();
    Q_INVOKABLE void saveLocalAiConfig(const QVariantMap& patch);
    Q_INVOKABLE void setLocalModelTier(const QString& tier);
    Q_INVOKABLE void downloadModelPack(const QString& tier);
    Q_INVOKABLE void importLocalModelDir(const QString& tier, const QString& srcDir);
    Q_INVOKABLE void uninstallModelPack(const QString& tier);
    Q_INVOKABLE void stopLocalWorker();
    Q_INVOKABLE void buildVisualIndex(const QStringList& assetIds = QStringList());
    Q_INVOKABLE void runLocalOcr(const QStringList& assetIds = QStringList());
    Q_INVOKABLE void runCropVisualSearch(const QString& assetId, double xNorm, double yNorm,
                                         double wNorm, double hNorm,
                                         const QString& omniQuery = QString());
    Q_INVOKABLE void clearCropSearchResults();
    Q_INVOKABLE void runImageFileSearch(const QString& filePathOrUrl,
                                        const QString& omniQuery = QString());
    Q_INVOKABLE void runClipboardImageSearch(const QString& omniQuery = QString());
    Q_INVOKABLE bool clipboardHasImageOrImageFile() const;

    // E3 方法：MCP 审批模式切换、Diff 提案审批、建议新标签池审核与近似废片选优
    Q_INVOKABLE void setMcpApprovalMode(const QString& mode);
    Q_INVOKABLE void refreshProposals(const QString& statusFilter = QStringLiteral("pending"));
    Q_INVOKABLE void openDiffPreview(const QString& proposalId = QString());
    Q_INVOKABLE void setDiffPreviewOpen(bool open);
    Q_INVOKABLE void approveProposal(const QString& proposalId, const QVariantList& selectedIndices = QVariantList());
    Q_INVOKABLE void rejectProposal(const QString& proposalId);
    Q_INVOKABLE void refreshSuggestedTags(const QString& statusFilter = QStringLiteral("pending"));
    Q_INVOKABLE void setSuggestedTagsModalOpen(bool open);
    Q_INVOKABLE void setAllowAiFreeTags(bool allow);
    Q_INVOKABLE void acceptSuggestedTag(const QString& id, const QString& customName = QString(),
                                        const QString& groupName = QString());
    Q_INVOKABLE void mapSuggestedTag(const QString& id, const QString& targetTagId);
    Q_INVOKABLE void ignoreSuggestedTag(const QString& id);
    Q_INVOKABLE void setCullingModalOpen(bool open);
    Q_INVOKABLE void scanCullingClusters(double similarityThreshold = 0.92, int maxHamming = 10,
                                         bool includePhashFallback = true);
    Q_INVOKABLE void applyCullingStackCover(const QStringList& assetIds, const QString& coverAssetId,
                                            const QString& title = QString());
    Q_INVOKABLE void applyCullingTagCleanup(const QStringList& nonKeeperIds,
                                            const QString& tagName = QStringLiteral("AI-待清理"),
                                            const QString& targetFolderId = QString());

    // E4 方法：ReferencePack、Watch Inbox 与浏览器采集令牌
    Q_INVOKABLE void refreshReferencePacks();
    Q_INVOKABLE void openReferencePackModal(const QString& packId = QString());
    Q_INVOKABLE void setReferencePackModalOpen(bool open);
    Q_INVOKABLE void loadReferencePackDetail(const QString& packId);
    Q_INVOKABLE void createReferencePackFromAssets(const QStringList& assetIds,
                                                   const QString& name = QString());
    Q_INVOKABLE void saveReferencePack(const QString& packId, const QString& name,
                                       const QString& promptTemplate, const QString& negativePrompt,
                                       const QString& styleNotes, const QVariantList& items);
    Q_INVOKABLE void deleteReferencePack(const QString& packId);
    Q_INVOKABLE void syncReferencePackFromBoardFrame(const QString& boardId,
                                                     const QString& frameNodeId = QString(),
                                                     const QString& customName = QString());
    Q_INVOKABLE void exportReferencePack(const QString& packId, const QString& outputDir,
                                         const QString& format = QStringLiteral("png"),
                                         int tileSize = 512);
    Q_INVOKABLE void feedReferencePackToComfyUi(const QString& packId,
                                                const QString& workflowId = QString(),
                                                const QString& promptOverride = QString());
    Q_INVOKABLE void refreshWatchInboxes();
    Q_INVOKABLE void setWatchInboxModalOpen(bool open);
    Q_INVOKABLE void saveWatchInbox(const QString& ruleId, const QString& name,
                                    const QString& watchPath, const QString& importMode,
                                    const QString& targetFolderId, const QString& autoTagsCsv,
                                    bool autoParseAi, bool autoStackBatch, bool enabled);
    Q_INVOKABLE void deleteWatchInbox(const QString& ruleId);
    Q_INVOKABLE void reloadWatchInboxes();
    Q_INVOKABLE void scanWatchInboxNow(const QString& ruleId);
    Q_INVOKABLE void rotateIngestToken();
    Q_INVOKABLE void copyIngestToken();
    Q_INVOKABLE void copyIngestEndpoint();
    Q_INVOKABLE void copyIngestPairingCode();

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
    [[nodiscard]] QVariantList comfyTemplates() const { return m_comfyTemplates; }
    [[nodiscard]] QVariantList externalMcpServers() const { return m_externalMcpServers; }
    [[nodiscard]] bool generatingImage() const noexcept { return m_generatingImage; }
    [[nodiscard]] bool stackDrawerOpen() const noexcept { return m_stackDrawerOpen; }
    [[nodiscard]] QVariantMap activeStackDetail() const { return m_activeStackDetail; }
    [[nodiscard]] bool aiMetaRescanning() const noexcept { return m_aiMetaRescanning; }
    [[nodiscard]] QVariantMap localAiConfig() const { return m_localAiConfig; }
    [[nodiscard]] QVariantMap hardwareProfile() const { return m_hardwareProfile; }
    [[nodiscard]] QVariantMap vramGuardDecision() const { return m_vramGuardDecision; }
    [[nodiscard]] QVariantMap localWorkerStatus() const { return m_localWorkerStatus; }
    [[nodiscard]] QVariantList modelPacks() const { return m_modelPacks; }
    [[nodiscard]] QVariantMap vectorStats() const { return m_vectorStats; }
    [[nodiscard]] bool cropSearching() const noexcept { return m_cropSearching; }
    [[nodiscard]] QVariantList cropSearchHits() const { return m_cropSearchHits; }
    [[nodiscard]] QString cropSearchEngine() const { return m_cropSearchEngine; }
    [[nodiscard]] int cropSearchTotalIndexed() const noexcept { return m_cropSearchTotalIndexed; }
    [[nodiscard]] bool imageSearching() const noexcept { return m_imageSearching; }
    [[nodiscard]] QString mcpApprovalMode() const;
    [[nodiscard]] QVariantList pendingProposals() const { return m_pendingProposals; }
    [[nodiscard]] int pendingProposalCount() const noexcept { return m_pendingProposalCount; }
    [[nodiscard]] bool diffPreviewOpen() const noexcept { return m_diffPreviewOpen; }
    [[nodiscard]] QVariantMap activeProposal() const { return m_activeProposal; }
    [[nodiscard]] QVariantList suggestedTags() const { return m_suggestedTags; }
    [[nodiscard]] int suggestedTagCount() const noexcept { return m_suggestedTagCount; }
    [[nodiscard]] bool suggestedTagsModalOpen() const noexcept { return m_suggestedTagsModalOpen; }
    [[nodiscard]] bool allowAiFreeTags() const noexcept { return m_allowAiFreeTags; }
    [[nodiscard]] bool cullingModalOpen() const noexcept { return m_cullingModalOpen; }
    [[nodiscard]] bool cullingScanning() const noexcept { return m_cullingScanning; }
    [[nodiscard]] QVariantList cullingClusters() const { return m_cullingClusters; }
    [[nodiscard]] QVariantMap cullingReport() const { return m_cullingReport; }
    [[nodiscard]] QVariantList referencePacks() const { return m_referencePacks; }
    [[nodiscard]] QVariantMap activeReferencePack() const { return m_activeReferencePack; }
    [[nodiscard]] bool referencePackModalOpen() const noexcept { return m_referencePackModalOpen; }
    [[nodiscard]] QVariantList watchInboxes() const { return m_watchInboxes; }
    [[nodiscard]] QVariantList watchInboxStatuses() const { return m_watchInboxStatuses; }
    [[nodiscard]] bool watchInboxModalOpen() const noexcept { return m_watchInboxModalOpen; }
    [[nodiscard]] QString ingestToken() const { return m_ingestToken; }
    [[nodiscard]] QString ingestEndpointBase() const { return m_ingestEndpointBase; }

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
    void stackDrawerChanged();
    void aiMetaRescanChanged();
    void localAiStateChanged();
    void cropSearchChanged();
    void imageSearchChanged();
    void proposalsChanged();
    void suggestedTagsChanged();
    void cullingChanged();
    void referencePacksChanged();
    void watchInboxesChanged();

private:
    static void onRustEvent(const char* eventType, const char* payloadJson,
                            void* userData) noexcept;
    void handleRustEventOnGuiThread(const QString& eventType, const QByteArray& payloadUtf8);
    void applyLoadedPayload(const QJsonObject& obj);
    void persistCurrentConfig();
    void scheduleUiContextSync(bool forceImmediate = false);
    void pushUiContextToRust(bool synchronous = false);
    void showToast(const QString& message, const QString& tone = QStringLiteral("info"));
    [[nodiscard]] uint64_t currentLibraryEpoch() const noexcept;
    void resetLibraryScopedState();

    template <typename FfiFn, typename ReplyFn, typename... Args>
    FfiCallResult dispatchForLibrary(EngineHandle& engine, BridgeDispatcher& dispatcher,
                                     AiMcpController* receiver, FfiFn ffiFn, ReplyFn&& onReply,
                                     Args&&... args) {
        const uint64_t expectedEpoch = currentLibraryEpoch();
        return FfiAsync::dispatchGuarded(
            engine, dispatcher, receiver, ffiFn,
            [this, expectedEpoch]() { return currentLibraryEpoch() == expectedEpoch; },
            std::forward<ReplyFn>(onReply), std::forward<Args>(args)...);
    }

    EngineController* m_engine = nullptr;
    LibraryController* m_library = nullptr;
    OrganizeController* m_organize = nullptr;
    BoardController* m_board = nullptr;
    AppShellController* m_shell = nullptr;
    MediaRegistry* m_mediaRegistry = nullptr;
    SafeEventHandle m_rustEventHandle;

    QString m_configDir;
    QString m_mcpBridgePath;
    QJsonObject m_rawConfig;

    QVariantList m_providers;
    QVariantMap m_slotsConfig;
    QVariantMap m_limitsConfig;
    QVariantMap m_mcpPermissions;
    bool m_mcpAutoStart = true;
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
    QVariantList m_confirmQueue;

    void sendChatToSession(const QString& sessionId, const QString& text, bool attachImages);
    void loadSessionMessages(const QString& sessionId);

    QString m_activeView = QStringLiteral("gallery");
    QStringList m_selectedAssetIds;
    QTimer m_uiContextSyncTimer;
    QTimer m_lazyLibraryRefreshTimer;
    std::shared_ptr<std::atomic<uint64_t>> m_uiContextSeq =
        std::make_shared<std::atomic<uint64_t>>(0);
    QString m_lastSyncedLibKey;
    uint64_t m_lastRefreshedLibEpoch = 0;
    QString m_lastRefreshedDbPath;
    bool m_autoStartApplied = false;
    uint64_t m_configSeq = 0;
    uint64_t m_stackDrawerSeq = 0;
    uint64_t m_nlSearchSeq = 0;
    uint64_t m_cropSearchSeq = 0;
    uint64_t m_imageSearchSeq = 0;
    uint64_t m_suggestedTagsSeq = 0;
    uint64_t m_cullingScanSeq = 0;
    uint64_t m_localAiStatusSeq = 0;

    bool m_chatSidebarOpen = false;
    QVariantList m_chatSessions;
    QString m_activeSessionId;
    QVariantList m_chatMessages;
    bool m_chatBusy = false;
    QString m_chatStatusText;

    bool m_aiTaskRunning = false;
    bool m_aiTaskIsGlobal = false;
    QString m_aiTaskLabel;
    int m_aiTaskDone = 0;
    int m_aiTaskTotal = 0;
    QString m_aiTaskCurrentItem;

    QVariantMap m_semanticStats;
    bool m_nlSearching = false;

    QVariantList m_comfyTemplates;
    QVariantList m_externalMcpServers;
    bool m_generatingImage = false;
    bool m_stackDrawerOpen = false;
    QVariantMap m_activeStackDetail;
    bool m_aiMetaRescanning = false;

    void applyE2StatusObject(const QJsonObject& obj);
    void handleVisualImageSearchResult(uint64_t seq, const QString& omniTrim,
                                       const QString& defaultSourceLabel,
                                       const FfiCallResult& res);

    QVariantMap m_localAiConfig;
    QVariantMap m_hardwareProfile;
    QVariantMap m_vramGuardDecision;
    QVariantMap m_localWorkerStatus;
    QVariantList m_modelPacks;
    QVariantMap m_vectorStats;
    bool m_cropSearching = false;
    QVariantList m_cropSearchHits;
    QString m_cropSearchEngine;
    int m_cropSearchTotalIndexed = 0;
    bool m_imageSearching = false;

    // E3 状态
    QVariantList m_pendingProposals;
    int m_pendingProposalCount = 0;
    bool m_diffPreviewOpen = false;
    QVariantMap m_activeProposal;
    QVariantList m_suggestedTags;
    int m_suggestedTagCount = 0;
    bool m_suggestedTagsModalOpen = false;
    bool m_allowAiFreeTags = false;
    bool m_cullingModalOpen = false;
    bool m_cullingScanning = false;
    QVariantList m_cullingClusters;
    QVariantMap m_cullingReport;

    // E4 状态
    QVariantList m_referencePacks;
    QVariantMap m_activeReferencePack;
    bool m_referencePackModalOpen = false;
    QVariantList m_watchInboxes;
    QVariantList m_watchInboxStatuses;
    bool m_watchInboxModalOpen = false;
    QString m_ingestToken;
    QString m_ingestEndpointBase;
};

}  // namespace miaopic
