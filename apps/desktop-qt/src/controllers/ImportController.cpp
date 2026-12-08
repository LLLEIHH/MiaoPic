#include "controllers/ImportController.h"

#include <QDir>
#include <QJSEngine>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMetaObject>

#include <type_traits>

#include "controllers/AppShellController.h"
#include "controllers/EngineController.h"
#include "controllers/LibraryController.h"
#include "miaopic_ffi.h"

namespace miaopic {

static_assert(!std::is_default_constructible_v<ImportController>,
              "QML_SINGLETON 必须不可默认构造，确保 Qt 6 调用 create() 工厂方法");

ImportController* ImportController::s_instance = nullptr;

ImportController::ImportController(QObject* parent) : QObject(parent) {
    m_progressEventHandle.bind(this);
}

void ImportController::setSingletonInstance(ImportController* instance) {
    s_instance = instance;
}

ImportController* ImportController::create(QQmlEngine* qmlEngine, QJSEngine* jsEngine) {
    Q_UNUSED(qmlEngine);
    Q_UNUSED(jsEngine);
    Q_ASSERT(s_instance != nullptr);
    QJSEngine::setObjectOwnership(s_instance, QJSEngine::CppOwnership);
    return s_instance;
}

void ImportController::initialize(EngineController* engineCtrl, LibraryController* libraryCtrl,
                                  AppShellController* shellCtrl) {
    m_engineCtrl = engineCtrl;
    m_libraryCtrl = libraryCtrl;
    m_shellCtrl = shellCtrl;
    if (m_libraryCtrl != nullptr) {
        auto syncDefaultMode = [this]() {
            if (!m_libraryCtrl->libraryOpen()) return;
            const QString libMode = m_libraryCtrl->libraryMode();
            const QString next = (libMode == QStringLiteral("indexed"))
                                     ? QStringLiteral("indexed")
                                     : QStringLiteral("managed");
            setImportMode(next);
        };
        connect(m_libraryCtrl, &LibraryController::libraryStateChanged, this, syncDefaultMode);
        syncDefaultMode();
    }
}

void ImportController::setImportMode(const QString& mode) {
    const QString norm =
        (mode == QStringLiteral("indexed")) ? QStringLiteral("indexed") : QStringLiteral("managed");
    if (m_importMode != norm) {
        m_importMode = norm;
        emit optionsChanged();
    }
}

void ImportController::setDuplicatePolicy(const QString& policy) {
    const QString norm =
        (policy == QStringLiteral("keep")) ? QStringLiteral("keep") : QStringLiteral("skip");
    if (m_duplicatePolicy != norm) {
        m_duplicatePolicy = norm;
        emit optionsChanged();
    }
}

double ImportController::progressRatio() const noexcept {
    if (m_totalCount <= 0) {
        return 0.0;
    }
    return qBound(0.0, static_cast<double>(m_doneCount) / static_cast<double>(m_totalCount), 1.0);
}

void ImportController::importEagleLibrary(const QString& eagleDirOrUrl, const QString& displayName,
                                          bool includeDeleted) {
    if (!ensureWritableLibrary()) {
        return;
    }
    if (m_importing || m_checkingDups) {
        showToast(QStringLiteral("当前已有导入任务在进行中，请稍候"), QStringLiteral("info"));
        return;
    }
    const QString dirPath = toLocalPath(eagleDirOrUrl);
    if (dirPath.isEmpty()) {
        showToast(QStringLiteral("请选择有效的 Eagle .library 目录"), QStringLiteral("error"));
        return;
    }

    m_importing = true;
    m_barVisible = true;
    m_importStatus = QStringLiteral("running");
    m_totalCount = 0;
    m_doneCount = 0;
    m_failedCount = 0;
    m_duplicateCount = 0;
    m_currentFile = QStringLiteral("正在扫描 Eagle 素材库...");
    m_lastSummary.clear();
    m_recentErrors.clear();
    emit progressChanged();

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this](const FfiCallResult& res) {
        m_importing = false;
        m_taskId.clear();
        if (!res.isOk()) {
            m_importStatus = QStringLiteral("failed");
            m_lastSummary = res.message;
            emit progressChanged();
            emit importFailed(res.codeStr, res.message);
            showToast(QStringLiteral("Eagle 导入失败：") + res.message, QStringLiteral("error"));
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
        const bool cancelled = obj.value(QStringLiteral("cancelled")).toBool();
        const int created = obj.value(QStringLiteral("assetsCreated")).toInt();
        const int folders = obj.value(QStringLiteral("foldersCreated")).toInt();
        const int skippedInvalid = obj.value(QStringLiteral("assetsSkippedInvalid")).toInt();
        m_importStatus = cancelled ? QStringLiteral("cancelled") : QStringLiteral("completed");
        m_lastSummary =
            cancelled
                ? QStringLiteral("已取消 Eagle 导入（已保留 %1 张素材 / %2 文件夹）").arg(created).arg(folders)
                : QStringLiteral("Eagle 导入完成：%1 张素材 / %2 文件夹（跳过无效 %3）")
                      .arg(created)
                      .arg(folders)
                      .arg(skippedInvalid);
        emit progressChanged();
        emit importCompleted(cancelled, created, skippedInvalid, 0);
        showToast(m_lastSummary, cancelled ? QStringLiteral("info") : QStringLiteral("ok"));
        if (m_libraryCtrl != nullptr) {
            m_libraryCtrl->notifyDataMutated();
            // Eagle 导入会新增索引根目录，须刷新离线状态并启动对应目录监听
            m_libraryCtrl->refreshOffline();
        }
    });

    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray dirUtf8 = dirPath.toUtf8();
    const QByteArray nameUtf8 = displayName.trimmed().toUtf8();

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_import_eagle_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), dirUtf8.constData(),
        nameUtf8.isEmpty() ? nullptr : nameUtf8.constData(), includeDeleted,
        &ImportController::onProgressEventStatic, m_progressEventHandle.asUserData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
        m_importing = false;
        m_importStatus = QStringLiteral("failed");
        m_lastSummary = submit.message;
        emit progressChanged();
        emit importFailed(submit.codeStr, submit.message);
        showToast(submit.message, QStringLiteral("error"));
        return;
    }

    const QJsonObject subObj = QJsonDocument::fromJson(submit.payloadJsonUtf8).object();
    m_taskId = subObj.value(QStringLiteral("taskId")).toString();
    emit progressChanged();
}

void ImportController::importPaths(const QStringList& paths, const QString& mode,
                                   const QString& targetFolderId) {
    if (!ensureWritableLibrary()) {
        return;
    }
    if (m_importing || m_checkingDups) {
        showToast(QStringLiteral("当前已有导入任务在进行中，请稍候"), QStringLiteral("info"));
        return;
    }
    QStringList cleanPaths;
    cleanPaths.reserve(paths.size());
    for (const QString& p : paths) {
        const QString local = toLocalPath(p);
        if (!local.isEmpty()) {
            cleanPaths.append(local);
        }
    }
    if (cleanPaths.isEmpty()) {
        return;
    }

    const QString effectiveMode = mode.isEmpty() ? m_importMode : mode;
    const QString effectiveFolder =
        (!targetFolderId.isEmpty())
            ? targetFolderId
            : (m_libraryCtrl->activeSection() == QStringLiteral("folder")
                   ? m_libraryCtrl->activeFolderId()
                   : QString());

    const bool isIndexedLib = (m_libraryCtrl->libraryMode() == QStringLiteral("indexed"));
    if (isIndexedLib && effectiveMode == QStringLiteral("indexed") && !effectiveFolder.isEmpty()) {
        QJsonObject checkReq{
            {QStringLiteral("paths"), QJsonArray::fromStringList(cleanPaths)},
            {QStringLiteral("targetFolderId"), effectiveFolder},
        };
        const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
        const QByteArray reqUtf8 = QJsonDocument(checkReq).toJson(QJsonDocument::Compact);
        m_checkingDups = true;
        auto& dispatcher = m_engineCtrl->dispatcher();
        const uint64_t reqId =
            dispatcher.registerRequest(this, [this, cleanPaths, effectiveMode, effectiveFolder](const FfiCallResult& res) {
                m_checkingDups = false;
                if (res.isOk()) {
                    const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
                    if (obj.value(QStringLiteral("needsConfirm")).toBool(false)) {
                        m_pendingIndexedPaths = cleanPaths;
                        m_pendingIndexedMode = effectiveMode;
                        m_pendingIndexedFolder = effectiveFolder;
                        QVariantMap plan{
                            {QStringLiteral("kind"), QStringLiteral("import_dup")},
                            {QStringLiteral("conflictCount"), obj.value(QStringLiteral("duplicateCount")).toInt()},
                            {QStringLiteral("sampleFileName"), obj.value(QStringLiteral("sampleFileName")).toString()},
                            {QStringLiteral("targetFolderName"), obj.value(QStringLiteral("targetFolderName")).toString()},
                        };
                        emit indexedDuplicateImportConfirmRequested(plan);
                        return;
                    }
                }
                startBatchImport(cleanPaths, effectiveMode, effectiveFolder, false, QString());
            });
        const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_import_check_indexed_dups_async(
            m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), reqUtf8.constData(),
            &BridgeDispatcher::onAsyncResult, &dispatcher));
        if (!submit.isOk()) {
            m_checkingDups = false;
            dispatcher.cancelRequest(reqId);
            startBatchImport(cleanPaths, effectiveMode, effectiveFolder, false, QString());
        }
        return;
    }

    startBatchImport(cleanPaths, effectiveMode, effectiveFolder, false, QString());
}

void ImportController::confirmPendingIndexedImport(const QString& strategy) {
    if (m_pendingIndexedPaths.isEmpty()) {
        return;
    }
    const QStringList paths = m_pendingIndexedPaths;
    const QString mode = m_pendingIndexedMode;
    const QString folder = m_pendingIndexedFolder;
    cancelPendingIndexedImport();
    if (!ensureWritableLibrary()) {
        return;
    }
    const QString dupPolicy =
        (strategy == QStringLiteral("copy")) ? QStringLiteral("keep") : QStringLiteral("skip");
    startBatchImport(paths, mode, folder, false, QString(), dupPolicy);
}

void ImportController::cancelPendingIndexedImport() {
    m_pendingIndexedPaths.clear();
    m_pendingIndexedMode.clear();
    m_pendingIndexedFolder.clear();
}

void ImportController::importFolderAt(const QString& dirOrUrl, const QString& parentFolderId,
                                      const QString& mode) {
    if (!ensureWritableLibrary()) {
        return;
    }
    const QString localDir = toLocalPath(dirOrUrl);
    if (localDir.isEmpty()) {
        return;
    }
    const QString effectiveMode = mode.isEmpty() ? m_importMode : mode;
    // 严格按鼠标右键所在层级定位：parentFolderId 为空即导入到根目录，不回退到当前选中文件夹
    const QString cleanParent = parentFolderId.trimmed();
    startBatchImport(QStringList{localDir}, effectiveMode, cleanParent, true, cleanParent);
}

void ImportController::startBatchImport(const QStringList& cleanPaths, const QString& effectiveMode,
                                        const QString& effectiveFolder,
                                        bool preserveFolderStructure,
                                        const QString& expandFolderAfter,
                                        const QString& duplicatePolicyOverride) {
    QJsonObject reqObj;
    reqObj.insert(QStringLiteral("paths"), QJsonArray::fromStringList(cleanPaths));
    reqObj.insert(QStringLiteral("mode"), effectiveMode);
    reqObj.insert(QStringLiteral("duplicatePolicy"),
                  duplicatePolicyOverride.isEmpty() ? m_duplicatePolicy : duplicatePolicyOverride);
    reqObj.insert(QStringLiteral("preserveFolderStructure"), preserveFolderStructure);
    if (!effectiveFolder.isEmpty()) {
        reqObj.insert(QStringLiteral("targetFolderId"), effectiveFolder);
    }

    m_importing = true;
    m_barVisible = true;
    m_importStatus = QStringLiteral("running");
    m_totalCount = 0;
    m_doneCount = 0;
    m_failedCount = 0;
    m_duplicateCount = 0;
    m_currentFile = preserveFolderStructure ? QStringLiteral("正在扫描文件夹层级...")
                                            : QStringLiteral("正在扫描待导入文件...");
    m_lastSummary.clear();
    m_recentErrors.clear();
    emit progressChanged();

    auto& dispatcher = m_engineCtrl->dispatcher();
    const bool isIndexedImport = (effectiveMode == QStringLiteral("indexed"));
    const uint64_t reqId =
        dispatcher.registerRequest(this, [this, expandFolderAfter, isIndexedImport](const FfiCallResult& res) {
        m_importing = false;
        m_taskId.clear();
        if (!res.isOk()) {
            m_importStatus = QStringLiteral("failed");
            m_lastSummary = res.message;
            emit progressChanged();
            emit importFailed(res.codeStr, res.message);
            showToast(QStringLiteral("导入失败：") + res.message, QStringLiteral("error"));
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
        const bool cancelled = obj.value(QStringLiteral("cancelled")).toBool();
        const int created = obj.value(QStringLiteral("created")).toInt();
        const int failed = obj.value(QStringLiteral("failed")).toInt();
        const int duplicates = obj.value(QStringLiteral("duplicates")).toInt();
        m_importStatus = cancelled ? QStringLiteral("cancelled") : QStringLiteral("completed");
        m_lastSummary =
            cancelled
                ? QStringLiteral("已取消导入（保留已入库 %1 张，重复 %2，失败 %3）")
                      .arg(created)
                      .arg(duplicates)
                      .arg(failed)
                : QStringLiteral("导入完成：新增 %1 张，重复 %2，失败 %3")
                      .arg(created)
                      .arg(duplicates)
                      .arg(failed);
        emit progressChanged();
        emit importCompleted(cancelled, created, failed, duplicates);
        showToast(m_lastSummary, cancelled ? QStringLiteral("info") : QStringLiteral("ok"));
        if (m_libraryCtrl != nullptr) {
            if (!expandFolderAfter.isEmpty()) {
                m_libraryCtrl->setFolderExpanded(expandFolderAfter, true);
            }
            m_libraryCtrl->notifyDataMutated();
            if (isIndexedImport && created > 0) {
                m_libraryCtrl->refreshOffline();
            }
        }
    });

    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray reqUtf8 = QJsonDocument(reqObj).toJson(QJsonDocument::Compact);

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_import_paths_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), reqUtf8.constData(),
        &ImportController::onProgressEventStatic, m_progressEventHandle.asUserData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
        m_importing = false;
        m_importStatus = QStringLiteral("failed");
        m_lastSummary = submit.message;
        emit progressChanged();
        emit importFailed(submit.codeStr, submit.message);
        showToast(submit.message, QStringLiteral("error"));
        return;
    }

    const QJsonObject subObj = QJsonDocument::fromJson(submit.payloadJsonUtf8).object();
    m_taskId = subObj.value(QStringLiteral("taskId")).toString();
    emit progressChanged();
}

void ImportController::cancelImport() {
    if (!m_importing || m_taskId.isEmpty() || m_engineCtrl == nullptr ||
        !m_engineCtrl->engineHandle().isValid()) {
        return;
    }
    const QByteArray tidUtf8 = m_taskId.toUtf8();
    (void)FfiCallResult::takeRaw(
        miaopic_import_cancel(m_engineCtrl->engineHandle().raw(), tidUtf8.constData()));
    m_currentFile = QStringLiteral("正在取消，已提交批次将保留...");
    emit progressChanged();
}

void ImportController::dismissBar() {
    if (!m_importing && m_barVisible) {
        m_barVisible = false;
        emit progressChanged();
    }
}

void ImportController::onProgressEventStatic(const char* eventType, const char* payloadJson,
                                             void* userData) {
    if (eventType == nullptr || payloadJson == nullptr || userData == nullptr) {
        return;
    }
    if (QString::fromUtf8(eventType) != QStringLiteral("import:progress")) {
        return;
    }
    const QByteArray payload(payloadJson);
    SafeEventHandle::postToGui<ImportController>(
        userData, [payload](ImportController* self) { self->handleProgressOnGui(payload); });
}

void ImportController::handleProgressOnGui(const QByteArray& payloadJsonUtf8) {
    const QJsonObject obj = QJsonDocument::fromJson(payloadJsonUtf8).object();
    m_totalCount = obj.value(QStringLiteral("total")).toInt();
    m_doneCount = obj.value(QStringLiteral("done")).toInt();
    m_failedCount = obj.value(QStringLiteral("failed")).toInt();
    m_duplicateCount = obj.value(QStringLiteral("duplicates")).toInt();
    m_currentFile = obj.value(QStringLiteral("currentFile")).toString();
    m_importStatus = obj.value(QStringLiteral("status")).toString(m_importStatus);

    const QJsonArray errs = obj.value(QStringLiteral("errors")).toArray();
    m_recentErrors.clear();
    for (const QJsonValue& e : errs) {
        m_recentErrors.append(e.toString());
    }
    emit progressChanged();
}

bool ImportController::ensureWritableLibrary() {
    if (m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid() ||
        m_libraryCtrl == nullptr || !m_libraryCtrl->libraryOpen()) {
        showToast(QStringLiteral("请先打开或创建一个素材库"), QStringLiteral("error"));
        return false;
    }
    if (m_libraryCtrl->readOnly()) {
        showToast(QStringLiteral("当前素材库处于只读模式，禁止导入写入"), QStringLiteral("error"));
        return false;
    }
    if (m_importing) {
        showToast(QStringLiteral("当前已有导入任务正在执行"), QStringLiteral("info"));
        return false;
    }
    return true;
}

void ImportController::showToast(const QString& msg, const QString& tone) {
    if (m_shellCtrl != nullptr) {
        m_shellCtrl->showToast(msg, tone);
    }
}

QString ImportController::toLocalPath(const QString& raw) {
    const QString trimmed = raw.trimmed();
    if (trimmed.isEmpty()) {
        return {};
    }
    if (trimmed.startsWith(QStringLiteral("file:"), Qt::CaseInsensitive)) {
        const QUrl url(trimmed);
        if (url.isLocalFile()) {
            return QDir::toNativeSeparators(url.toLocalFile());
        }
    }
    return QDir::toNativeSeparators(trimmed);
}

}  // namespace miaopic
