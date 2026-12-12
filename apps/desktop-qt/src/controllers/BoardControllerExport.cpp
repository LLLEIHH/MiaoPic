#include "controllers/BoardController.h"

#include <QBuffer>
#include <QClipboard>
#include <QColor>
#include <QColorSpace>
#include <QDir>
#include <QFileInfo>
#include <QFont>
#include <QGuiApplication>
#include <QImage>
#include <QJsonArray>
#include <QJsonObject>
#include <QMimeData>
#include <QPainter>
#include <QPainterPath>
#include <QThreadPool>
#include <QTransform>
#include <QUuid>

#include <algorithm>
#include <cmath>
#include <limits>
#include <utility>

#include "controllers/EngineController.h"
#include "controllers/LibraryController.h"
#include "miaopic_ffi.h"
#include "providers/MediaImageProvider.h"
#include "providers/MediaRegistry.h"

namespace miaopic {

namespace {

constexpr const char* kBoardClipboardMime = "application/x-miaopic-board-nodes";

struct CollageNodeSnap {
    QString nodeType;
    double wx = 0.0;
    double wy = 0.0;
    double width = 200.0;
    double height = 200.0;
    double rotation = 0.0;
    QString absPath;
    QString fileHash;
    bool flipH = false;
    bool flipV = false;
    bool grayscale = false;
    bool hasCrop = false;
    double cropX = 0.0;
    double cropY = 0.0;
    double cropW = 1.0;
    double cropH = 1.0;
    QString title;
    QString text;
    double fontSize = 14.0;
    int fontWeight = 400;
    bool italic = false;
    bool underline = false;
    QString textColor;
    QString bgColor;
    double bgOpacity = 1.0;
    double bgRadius = 8.0;
    QString textAlign;
    QString borderColor;
};

QImage applyNodeImageEffects(const QImage& src, bool hasCrop, double cx, double cy, double cw,
                             double ch, bool flipH, bool flipV, bool grayscale,
                             double rotationDeg, bool bakeRotation) {
    if (src.isNull()) return {};
    QImage img = src;
    if (hasCrop) {
        const int rx = std::clamp(static_cast<int>(std::round(cx * img.width())), 0, img.width() - 1);
        const int ry =
            std::clamp(static_cast<int>(std::round(cy * img.height())), 0, img.height() - 1);
        const int rw = std::clamp(static_cast<int>(std::round(cw * img.width())), 1, img.width() - rx);
        const int rh =
            std::clamp(static_cast<int>(std::round(ch * img.height())), 1, img.height() - ry);
        img = img.copy(rx, ry, rw, rh);
    }
    if (flipH || flipV) {
        img = img.mirrored(flipH, flipV);
    }
    if (grayscale) {
        img = img.convertToFormat(QImage::Format_Grayscale8).convertToFormat(QImage::Format_ARGB32);
    }
    if (bakeRotation && std::abs(rotationDeg) > 1e-3) {
        QTransform tr;
        tr.rotate(rotationDeg);
        img = img.transformed(tr, Qt::SmoothTransformation);
    }
    QImage out = img.convertToFormat(QImage::Format_ARGB32);
    out.setColorSpace(QColorSpace::SRgb);
    return out;
}

QColor parseColorOr(const QString& hex, const QColor& fallback) {
    if (hex.trimmed().isEmpty()) return fallback;
    const QColor c(hex.trimmed());
    return c.isValid() ? c : fallback;
}

}  // namespace

void BoardController::copyImageNodeBitmap(const QString& nodeId) {
    const int idx = findNodeIndex(nodeId);
    if (idx < 0) return;
    const BoardNodeItemData n = m_nodes[static_cast<size_t>(idx)];
    if (n.nodeType != QStringLiteral("image") || n.assetId.isEmpty() || n.assetOffline ||
        n.assetAbsPath.isEmpty()) {
        showToast(QStringLiteral("无法复制位图：原图离线或已缺失"), QStringLiteral("error"));
        return;
    }

    const QString cacheRoot = m_mediaRegistry != nullptr ? m_mediaRegistry->cacheRoot() : QString();
    const QString marker = QUuid::createUuid().toString(QUuid::WithoutBraces);
    m_lastCopiedClipboardMarker = marker;

    UiAsync::runOnPool(
        nullptr, this,
        [n, cacheRoot]() {
            MediaLoadState st;
            QImage decoded = decodeRustPreviewToImage(n.assetAbsPath, cacheRoot, 2560, &st,
                                                      n.assetFileHash);
            if (decoded.isNull()) {
                return std::pair<QImage, QString>{
                    {}, st.errorMessage.isEmpty() ? QStringLiteral("位图解码失败") : st.errorMessage};
            }
            QImage finalImg = applyNodeImageEffects(decoded, n.cachedHasCrop, n.cachedCropX,
                                                    n.cachedCropY, n.cachedCropW, n.cachedCropH,
                                                    n.cachedFlipH, n.cachedFlipV, n.cachedGrayscale,
                                                    n.rotation, true);
            return std::pair<QImage, QString>{std::move(finalImg), QString()};
        },
        [this, marker](std::pair<QImage, QString> res) {
            auto& [img, err] = res;
            if (img.isNull()) {
                showToast(QStringLiteral("复制位图失败：") + err, QStringLiteral("error"));
                return;
            }
            if (QClipboard* cb = QGuiApplication::clipboard(); cb != nullptr) {
                auto* mime = new QMimeData();
                mime->setImageData(img);
                if (m_lastCopiedClipboardMarker == marker && !m_nodeClipboard.empty()) {
                    mime->setData(QString::fromLatin1(kBoardClipboardMime), marker.toUtf8());
                }
                cb->setMimeData(mime);
            }
            showToast(QStringLiteral("已复制图片位图（%1×%2）").arg(img.width()).arg(img.height()),
                      QStringLiteral("ok"));
        });
}

void BoardController::copySelectedNodesToClipboard() {
    if (!m_boardOpen || m_selectedIds.isEmpty()) return;

    QStringList srcIds = m_selectedIds;
    QSet<QString> srcSet(srcIds.begin(), srcIds.end());
    for (const QString& id : m_selectedIds) {
        const int idx = findNodeIndex(id);
        if (idx >= 0 && m_nodes[static_cast<size_t>(idx)].nodeType == QStringLiteral("frame")) {
            for (const QString& cid : collectDescendantIds(id)) {
                if (!srcSet.contains(cid)) {
                    srcSet.insert(cid);
                    srcIds.append(cid);
                }
            }
        }
    }

    m_nodeClipboard.clear();
    m_nodeClipboard.reserve(static_cast<size_t>(srcIds.size()));
    for (const QString& id : srcIds) {
        const int idx = findNodeIndex(id);
        if (idx < 0) continue;
        BoardNodeItemData snap = m_nodes[static_cast<size_t>(idx)];
        if (!snap.parentId.isEmpty() && !srcSet.contains(snap.parentId)) {
            const QPointF w = computeWorldPos(snap.id);
            snap.parentId.clear();
            snap.x = w.x();
            snap.y = w.y();
        }
        m_nodeClipboard.push_back(std::move(snap));
    }

    if (m_selectedIds.size() == 1) {
        const int idx = findNodeIndex(m_selectedIds.first());
        if (idx >= 0) {
            const BoardNodeItemData& n = m_nodes[static_cast<size_t>(idx)];
            if (n.nodeType == QStringLiteral("image") && !n.assetId.isEmpty() && !n.assetOffline) {
                copyImageNodeBitmap(n.id);
                return;
            }
            if (n.nodeType == QStringLiteral("text")) {
                if (QClipboard* cb = QGuiApplication::clipboard(); cb != nullptr) {
                    const QString marker = QUuid::createUuid().toString(QUuid::WithoutBraces);
                    m_lastCopiedClipboardMarker = marker;
                    auto* mime = new QMimeData();
                    mime->setText(n.cachedText);
                    mime->setData(QString::fromLatin1(kBoardClipboardMime), marker.toUtf8());
                    cb->setMimeData(mime);
                }
                showToast(QStringLiteral("已复制纯文本与节点到剪贴板"), QStringLiteral("ok"));
                return;
            }
        }
    }

    if (QClipboard* cb = QGuiApplication::clipboard(); cb != nullptr) {
        const QString marker = QUuid::createUuid().toString(QUuid::WithoutBraces);
        m_lastCopiedClipboardMarker = marker;
        auto* mime = new QMimeData();
        mime->setData(QString::fromLatin1(kBoardClipboardMime), marker.toUtf8());
        cb->setMimeData(mime);
    }
    showToast(QStringLiteral("已复制 %1 个白板节点").arg(m_selectedIds.size()), QStringLiteral("ok"));
}

bool BoardController::canPaste() const {
    if (!m_nodeClipboard.empty()) return true;
    const QClipboard* cb = QGuiApplication::clipboard();
    if (cb == nullptr) return false;
    const QMimeData* mime = cb->mimeData();
    if (mime == nullptr) return false;
    return mime->hasImage() || mime->hasText() || mime->hasFormat(QString::fromLatin1(kBoardClipboardMime));
}

void BoardController::pasteAtWorld(double worldX, double worldY) {
    if (!m_boardOpen || !ensureWritable(QStringLiteral("paste"))) return;
    const QClipboard* cb = QGuiApplication::clipboard();
    const QMimeData* mime = cb != nullptr ? cb->mimeData() : nullptr;

    const bool hasBoardMarker =
        mime != nullptr && mime->hasFormat(QString::fromLatin1(kBoardClipboardMime)) &&
        QString::fromUtf8(mime->data(QString::fromLatin1(kBoardClipboardMime))) ==
            m_lastCopiedClipboardMarker;

    // 1) 优先粘贴刚复制的白板内部节点集合
    if ((hasBoardMarker || (mime == nullptr)) && !m_nodeClipboard.empty()) {
        double minX = std::numeric_limits<double>::infinity();
        double minY = std::numeric_limits<double>::infinity();
        for (const BoardNodeItemData& n : m_nodeClipboard) {
            if (n.parentId.isEmpty()) {
                minX = std::min(minX, n.x);
                minY = std::min(minY, n.y);
            }
        }
        if (!std::isfinite(minX)) minX = 0.0;
        if (!std::isfinite(minY)) minY = 0.0;

        QHash<QString, QString> idMap;
        for (const BoardNodeItemData& n : m_nodeClipboard) idMap.insert(n.id, makeNodeId());

        BoardUndoEntry u;
        QStringList newSel;
        for (const BoardNodeItemData& src : m_nodeClipboard) {
            BoardNodeItemData copy = src;
            copy.id = idMap.value(src.id);
            if (!copy.parentId.isEmpty() && idMap.contains(copy.parentId)) {
                copy.parentId = idMap.value(copy.parentId);
            } else {
                copy.parentId.clear();
                copy.x = worldX + (src.x - minX);
                copy.y = worldY + (src.y - minY);
            }
            copy.zIndex = nextLocalTopZ();
            m_nodeIndexById.insert(copy.id, static_cast<int>(m_nodes.size()));
            m_nodes.push_back(copy);
            m_dirty.nodeCount = true;
            markDirtyUpsert(copy.id);
            u.addedIds.append(copy.id);
            u.afterNodes.insert(copy.id, copy);
            if (copy.parentId.isEmpty()) newSel.append(copy.id);
        }
        if (!u.addedIds.isEmpty()) {
            pushUndo(std::move(u));
            m_selectedIds = newSel.isEmpty() ? u.addedIds : newSel;
            registerNodeAssets();
            rebuildNodesVariant();
            emit selectionChanged();
            flushDirtyPatch();
        }
        return;
    }

    // 2) 系统剪贴板截图/位图 -> 异步入库并自动放置到当前白板坐标
    if (cb != nullptr) {
        const QImage img = cb->image();
        if (!img.isNull()) {
            const QString dbPath = m_libraryCtrl->currentDbPath();
            const uint64_t epoch = m_libraryCtrl->libraryEpoch();
            const QString bid = m_boardId;
            UiAsync::runOnPool(
                nullptr, this,
                [img]() {
                    QByteArray pngBytes;
                    QBuffer buf(&pngBytes);
                    buf.open(QIODevice::WriteOnly);
                    if (!img.save(&buf, "PNG")) pngBytes.clear();
                    return pngBytes;
                },
                [this, dbPath, epoch, bid, worldX, worldY](QByteArray pngBytes) {
                    if (pngBytes.isEmpty()) {
                        showToast(QStringLiteral("剪贴板位图编码失败"), QStringLiteral("error"));
                        return;
                    }
                    if (!m_boardOpen || m_boardId != bid || m_libraryCtrl == nullptr ||
                        m_libraryCtrl->libraryEpoch() != epoch) {
                        return;
                    }
                    FfiAsync::dispatchOrFail(
                        m_engineCtrl->engineHandle(), m_engineCtrl->dispatcher(), this,
                        miaopic_import_clipboard_async,
                        [this, epoch, bid, worldX, worldY](const FfiCallResult& res) {
                            if (!res.isOk()) {
                                showToast(QStringLiteral("粘贴截图入库失败：") + res.message,
                                          QStringLiteral("error"));
                                return;
                            }
                            if (!m_boardOpen || m_boardId != bid || m_libraryCtrl == nullptr ||
                                m_libraryCtrl->libraryEpoch() != epoch) {
                                return;
                            }
                            const QJsonObject obj = JsonUtil::parseObject(res.payloadJsonUtf8);
                            const QString aid = obj.value(QStringLiteral("assetId")).toString();
                            const double nw = obj.value(QStringLiteral("width")).toDouble();
                            const double nh = obj.value(QStringLiteral("height")).toDouble();
                            const QString absPath = obj.value(QStringLiteral("absPath")).toString();
                            const QString fileHash = obj.value(QStringLiteral("fileHash")).toString();
                            const QString fileName = obj.value(QStringLiteral("fileName")).toString();
                            m_libraryCtrl->notifyDataMutated();
                            if (aid.isEmpty()) return;

                            BoardNodeItemData n;
                            n.id = makeNodeId();
                            n.nodeType = QStringLiteral("image");
                            n.assetId = aid;
                            n.x = worldX;
                            n.y = worldY;
                            const double aspect = (nw > 0.0 && nh > 0.0) ? (nw / nh) : 1.0;
                            double initW = 280.0;
                            double initH = initW / aspect;
                            if (initH > 520.0) {
                                initH = 520.0;
                                initW = std::max(40.0, initH * aspect);
                            }
                            n.width = initW;
                            n.height = std::max(40.0, initH);
                            n.zIndex = nextLocalTopZ();
                            n.naturalWidth = nw;
                            n.naturalHeight = nh;
                            n.assetAbsPath = absPath;
                            n.assetFileHash = fileHash;
                            n.assetFileName = fileName;
                            n.assetExt = QStringLiteral("png");

                            BoardUndoEntry u;
                            u.addedIds.append(n.id);
                            u.afterNodes.insert(n.id, n);
                            m_nodeIndexById.insert(n.id, static_cast<int>(m_nodes.size()));
                            m_nodes.push_back(n);
                            m_dirty.nodeCount = true;
                            markDirtyUpsert(n.id);
                            pushUndo(std::move(u));
                            m_selectedIds = {n.id};
                            registerNodeAssets();
                            rebuildNodesVariant();
                            emit selectionChanged();
                            flushDirtyPatch();
                            showToast(QStringLiteral("已粘贴截图并自动入库"), QStringLiteral("ok"));
                        },
                        [this](const FfiCallResult& sub) {
                            showToast(sub.message, QStringLiteral("error"));
                        },
                        dbPath.toUtf8().constData(),
                        reinterpret_cast<const uint8_t*>(pngBytes.constData()),
                        static_cast<uintptr_t>(pngBytes.size()), nullptr, nullptr);
                });
            return;
        }

        // 3) 系统剪贴板纯文本 -> 新建文字注释节点
        const QString text = cb->text().trimmed();
        if (!text.isEmpty()) {
            addTextNode(text, worldX, worldY, 260.0, 110.0);
            return;
        }
    }

    showToast(QStringLiteral("剪贴板中没有可粘贴的白板节点、截图或文本"), QStringLiteral("info"));
}

void BoardController::exportNodesAsCollagePng(const QStringList& nodeIds,
                                              const QString& outputPathOrUrl, double scale) {
    if (!m_boardOpen || nodeIds.isEmpty()) return;
    QString localPath = AppPaths::toCleanLocalPath(outputPathOrUrl);
    if (localPath.isEmpty()) return;
    if (!localPath.endsWith(QStringLiteral(".png"), Qt::CaseInsensitive)) {
        localPath += QStringLiteral(".png");
    }

    QSet<QString> targetSet(nodeIds.begin(), nodeIds.end());
    for (const QString& id : nodeIds) {
        const int idx = findNodeIndex(id);
        if (idx >= 0 && m_nodes[static_cast<size_t>(idx)].nodeType == QStringLiteral("frame")) {
            for (const QString& cid : collectDescendantIds(id)) targetSet.insert(cid);
        }
    }

    std::vector<CollageNodeSnap> snaps;
    double minX = std::numeric_limits<double>::infinity();
    double minY = std::numeric_limits<double>::infinity();
    double maxX = -std::numeric_limits<double>::infinity();
    double maxY = -std::numeric_limits<double>::infinity();

    for (const BoardNodeItemData& n : m_nodes) {
        if (!targetSet.contains(n.id)) continue;
        const QPointF w = computeWorldPos(n.id);
        CollageNodeSnap s;
        s.nodeType = n.nodeType;
        s.wx = w.x();
        s.wy = w.y();
        s.width = n.width;
        s.height = n.height;
        s.rotation = n.rotation;
        s.absPath = n.assetOffline ? QString() : n.assetAbsPath;
        s.fileHash = n.assetFileHash;
        s.flipH = n.cachedFlipH;
        s.flipV = n.cachedFlipV;
        s.grayscale = n.cachedGrayscale;
        s.hasCrop = n.cachedHasCrop;
        s.cropX = n.cachedCropX;
        s.cropY = n.cachedCropY;
        s.cropW = n.cachedCropW;
        s.cropH = n.cachedCropH;
        s.title = n.cachedTitle;
        s.text = n.cachedText;
        s.fontSize = n.cachedFontSize;
        s.fontWeight = n.cachedFontWeight > 0 ? n.cachedFontWeight : (n.cachedBold ? 700 : 400);
        s.italic = n.cachedItalic;
        s.underline = n.cachedUnderline;
        s.textColor = n.cachedTextColor;
        s.bgColor = n.cachedBgColor;
        s.bgOpacity = n.cachedBgOpacity;
        s.bgRadius = n.cachedBgRadius;
        s.textAlign = n.cachedTextAlign;
        s.borderColor = n.cachedBorderColor;

        // 考虑旋转后外接矩形的保守包围盒
        const double diag = std::abs(s.rotation) > 1e-3 ? std::hypot(s.width, s.height) * 0.5 : 0.0;
        const double cx = s.wx + s.width * 0.5;
        const double cy = s.wy + s.height * 0.5;
        minX = std::min(minX, diag > 0.0 ? (cx - diag) : s.wx);
        minY = std::min(minY, diag > 0.0 ? (cy - diag) : s.wy);
        maxX = std::max(maxX, diag > 0.0 ? (cx + diag) : (s.wx + s.width));
        maxY = std::max(maxY, diag > 0.0 ? (cy + diag) : (s.wy + s.height));
        snaps.push_back(std::move(s));
    }
    if (snaps.empty()) return;

    const QString cacheRoot = m_mediaRegistry != nullptr ? m_mediaRegistry->cacheRoot() : QString();
    const double reqScale = std::clamp(scale, 1.0, 4.0);

    UiAsync::runOnPool(
        nullptr, this,
        [snaps = std::move(snaps), minX, minY, maxX, maxY, reqScale, localPath, cacheRoot]() {
            constexpr double kMargin = 24.0;
            const double worldW = std::max(1.0, (maxX - minX) + kMargin * 2.0);
            const double worldH = std::max(1.0, (maxY - minY) + kMargin * 2.0);
            const double maxEdgeScale = 8192.0 / std::max(worldW, worldH);
            const double effScale = std::min(reqScale, maxEdgeScale);
            const int pxW = std::max(1, static_cast<int>(std::ceil(worldW * effScale)));
            const int pxH = std::max(1, static_cast<int>(std::ceil(worldH * effScale)));

            QImage canvas(pxW, pxH, QImage::Format_ARGB32_Premultiplied);
            canvas.fill(QColor(0x12, 0x12, 0x12));

            QPainter p(&canvas);
            p.setRenderHints(QPainter::Antialiasing | QPainter::SmoothPixmapTransform |
                             QPainter::TextAntialiasing);
            p.scale(effScale, effScale);
            p.translate(kMargin - minX, kMargin - minY);

            for (const CollageNodeSnap& n : snaps) {
                p.save();
                const double cx = n.wx + n.width * 0.5;
                const double cy = n.wy + n.height * 0.5;
                if (std::abs(n.rotation) > 1e-3) {
                    p.translate(cx, cy);
                    p.rotate(n.rotation);
                    p.translate(-cx, -cy);
                }
                const QRectF rect(n.wx, n.wy, n.width, n.height);

                if (n.nodeType == QStringLiteral("frame")) {
                    QColor fill = parseColorOr(n.bgColor, QColor(0x18, 0x18, 0x1C));
                    fill.setAlphaF(0.76f);
                    const QColor border = parseColorOr(n.borderColor, QColor(0x3A, 0x3A, 0x42));
                    QPainterPath path;
                    path.addRoundedRect(rect, 10.0, 10.0);
                    p.fillPath(path, fill);
                    p.setPen(QPen(border, 1.5));
                    p.drawPath(path);

                    const QRectF headerRect(n.wx, n.wy, n.width, std::min(28.0, n.height));
                    p.setClipPath(path);
                    p.fillRect(headerRect, QColor(0x22, 0x22, 0x28, 220));
                    p.setPen(QColor(0xF0, 0xF0, 0xF4));
                    QFont hf;
                    hf.setPixelSize(13);
                    hf.setWeight(QFont::DemiBold);
                    p.setFont(hf);
                    p.drawText(headerRect.adjusted(10, 0, -10, 0), Qt::AlignVCenter | Qt::AlignLeft,
                               n.title.isEmpty() ? QStringLiteral("小画板") : n.title);
                } else if (n.nodeType == QStringLiteral("image")) {
                    if (!n.absPath.isEmpty()) {
                        MediaLoadState st;
                        QImage decoded = decodeRustPreviewToImage(n.absPath, cacheRoot, 2560, &st,
                                                                  n.fileHash);
                        if (!decoded.isNull()) {
                            QImage ready = applyNodeImageEffects(
                                decoded, n.hasCrop, n.cropX, n.cropY, n.cropW, n.cropH, n.flipH,
                                n.flipV, n.grayscale, 0.0, false);
                            const QSizeF fit =
                                QSizeF(ready.size()).scaled(rect.size(), Qt::KeepAspectRatio);
                            const QRectF dst(rect.x() + (rect.width() - fit.width()) * 0.5,
                                             rect.y() + (rect.height() - fit.height()) * 0.5,
                                             fit.width(), fit.height());
                            p.drawImage(dst, ready);
                        }
                    }
                } else if (n.nodeType == QStringLiteral("text")) {
                    if (n.bgOpacity > 0.01) {
                        QColor bg = parseColorOr(n.bgColor, QColor(0x2A, 0x2A, 0x2A));
                        bg.setAlphaF(static_cast<float>(std::clamp(n.bgOpacity, 0.0, 1.0)));
                        QPainterPath path;
                        path.addRoundedRect(rect, n.bgRadius, n.bgRadius);
                        p.fillPath(path, bg);
                        p.setPen(QPen(QColor(0x42, 0x42, 0x4A, 180), 1.0));
                        p.drawPath(path);
                    }
                    QFont tf;
                    tf.setPixelSize(std::clamp(static_cast<int>(std::round(n.fontSize)), 8, 200));
                    tf.setWeight(static_cast<QFont::Weight>(std::clamp(n.fontWeight, 100, 900)));
                    tf.setItalic(n.italic);
                    tf.setUnderline(n.underline);
                    p.setFont(tf);
                    p.setPen(parseColorOr(n.textColor, QColor(0xEC, 0xEC, 0xF0)));
                    int flags = Qt::TextWordWrap | Qt::AlignTop;
                    if (n.textAlign == QStringLiteral("center")) flags |= Qt::AlignHCenter;
                    else if (n.textAlign == QStringLiteral("right")) flags |= Qt::AlignRight;
                    else flags |= Qt::AlignLeft;
                    p.drawText(rect.adjusted(10, 10, -10, -10), flags, n.text);
                }
                p.restore();
            }
            p.end();

            QDir().mkpath(QFileInfo(localPath).absolutePath());
            const bool saved = canvas.save(localPath, "PNG");
            return std::tuple<bool, int, int>{saved, pxW, pxH};
        },
        [this, localPath](std::tuple<bool, int, int> res) {
            const auto [saved, pxW, pxH] = res;
            if (saved) {
                const QString msg =
                    QStringLiteral("已导出高清拼图 PNG（%1×%2）").arg(pxW).arg(pxH);
                showToast(msg, QStringLiteral("ok"));
                emit exportCompleted(true, localPath, msg);
            } else {
                const QString msg = QStringLiteral("导出拼图 PNG 失败，请检查目标路径权限");
                showToast(msg, QStringLiteral("error"));
                emit exportCompleted(false, localPath, msg);
            }
        });
}

}  // namespace miaopic
