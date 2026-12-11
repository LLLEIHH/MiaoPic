#pragma once

#include <QObject>
#include <QQmlEngine>
#include <QString>
#include <QVariantList>
#include <QVariantMap>

#include "controllers/ControllerCommon.h"

namespace miaopic {

class AppShellController;
class EngineController;
class LibraryController;

/// Step 1.4 Omni-Bar 词法解析、键入提示、色彩预设与智能文件夹 CRUD 控制器（QML 单例）。
class SearchController : public QObject {
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

    Q_PROPERTY(QVariantList colorPresets READ colorPresets CONSTANT)

public:
    explicit SearchController(QObject* parent);
    ~SearchController() override = default;

    MIAOPIC_QML_SINGLETON(SearchController);

    void initialize(EngineController* engineCtrl, LibraryController* libraryCtrl,
                    AppShellController* shellCtrl);

    /// 纯内存调用 Rust 词法解析器（单一真源，杜绝前后端胶囊语义分叉）。
    Q_INVOKABLE QVariantMap parseQuery(const QString& queryText) const;

    /// 根据当前活跃输入框中的未提交片段生成实时补全提示（字段 / 作用域 / 预设色 / 格式 / 标签 / 日期）。
    Q_INVOKABLE QVariantList suggestHints(const QString& pendingToken) const;

    // 智能文件夹 CRUD
    Q_INVOKABLE void createSmartFolder(const QString& name, const QString& queryText);
    Q_INVOKABLE void renameSmartFolder(const QString& id, const QString& newName);
    Q_INVOKABLE void updateSmartFolderQuery(const QString& id, const QString& queryText);
    Q_INVOKABLE void deleteSmartFolder(const QString& id);

    [[nodiscard]] QVariantList colorPresets() const { return m_colorPresets; }

signals:
    void smartFolderCreated(const QString& id, const QString& name);
    void smartFolderMutated(const QString& action);
    void smartFolderFailed(const QString& action, const QString& code, const QString& message);

private:
    template <typename FfiFn, typename OkFn, typename... Args>
    void dispatchSmartOp(const QString& action, const QString& errPrefix, FfiFn ffiFn, OkFn&& onOk,
                         Args&&... args);
    bool ensureWritable(const QString& action);
    void showToast(const QString& msg, const QString& tone = QStringLiteral("info"));
    static QVariantList buildColorPresets();

    EngineController* m_engineCtrl = nullptr;
    LibraryController* m_libraryCtrl = nullptr;
    AppShellController* m_shellCtrl = nullptr;
    QVariantList m_colorPresets;
};

}  // namespace miaopic
