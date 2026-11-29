#include "controllers/ImportController.h"

#include <QBuffer>
#include <QClipboard>
#include <QDir>
#include <QGuiApplication>
#include <QImage>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMimeData>

#include "controllers/EngineController.h"
#include "controllers/LibraryController.h"
#include "miaopic_ffi.h"

namespace miaopic {

void ImportController::importUrls(const QList<QUrl>& urls, const QString& mode,
                                  const QString& targetFolderId) {
    QStringList localPaths;
    localPaths.reserve(urls.size());
    for (const QUrl& u : urls) {
        if (u.isLocalFile()) {
            localPaths.append(QDir::toNativeSeparators(u.toLocalFile()));
        }
    }
    if (localPaths.isEmpty()) {
        showToast(QStringLiteral("未检测到有效的本地文件或文件夹路径"), QStringLiteral("info"));
        return;
    }
    importPaths(localPaths, mode, targetFolderId);
}

void ImportController::pasteFromClipboard(const QString& targetFolderId) {
    if (!ensureWritableLibrary()) {
        return;
    }
    QClipboard* cb = QGuiApplication::clipboard();
    if (cb == nullptr) {
        return;
    }

    const QMimeData* mime = cb->mimeData();
    if (mime != nullptr && mime->hasUrls()) {
        QList<QUrl> localUrls;
        for (const QUrl& u : mime->urls()) {
            if (u.isLocalFile()) {
                localUrls.append(u);
            }
        }
        if (!localUrls.isEmpty()) {
            importUrls(localUrls, m_importMode, targetFolderId);
            return;
        }
    }

    const QImage img = cb->image();
    if (img.isNull()) {
        showToast(QStringLiteral("剪贴板中没有可导入的图片或文件"), QStringLiteral("info"));
        return;
    }

    QByteArray pngBytes;
    QBuffer buffer(&pngBytes);
    buffer.open(QIODevice::WriteOnly);
    if (!img.save(&buffer, "PNG") || pngBytes.isEmpty()) {
        showToast(QStringLiteral("剪贴板位图编码 PNG 失败"), QStringLiteral("error"));
        return;
    }

    const QString effectiveFolder =
        (!targetFolderId.isEmpty())
            ? targetFolderId
            : (m_libraryCtrl->activeSection() == QStringLiteral("folder")
                   ? m_libraryCtrl->activeFolderId()
                   : QString());

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest([this](const FfiCallResult& res) {
        if (!res.isOk()) {
            showToast(QStringLiteral("剪贴板入库失败：") + res.message, QStringLiteral("error"));
            emit importFailed(res.codeStr, res.message);
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(res.payloadJson.toUtf8()).object();
        const bool dup = obj.value(QStringLiteral("duplicate")).toBool();
        const int w = obj.value(QStringLiteral("width")).toInt();
        const int h = obj.value(QStringLiteral("height")).toInt();
        showToast(dup ? QStringLiteral("剪贴板图片已存在于素材库（已去重）")
                      : QStringLiteral("已从剪贴板入库（%1×%2 PNG）").arg(w).arg(h),
                  dup ? QStringLiteral("info") : QStringLiteral("ok"));
        emit importCompleted(false, dup ? 0 : 1, 0, dup ? 1 : 0);
        if (m_libraryCtrl != nullptr) {
            m_libraryCtrl->notifyDataMutated();
        }
    });

    const QByteArray dbUtf8 = m_libraryCtrl->currentDbPath().toUtf8();
    const QByteArray folderUtf8 = effectiveFolder.toUtf8();

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_import_clipboard_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(),
        reinterpret_cast<const uint8_t*>(pngBytes.constData()),
        static_cast<uintptr_t>(pngBytes.size()), nullptr,
        folderUtf8.isEmpty() ? nullptr : folderUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
        showToast(submit.message, QStringLiteral("error"));
    }
}

}  // namespace miaopic
