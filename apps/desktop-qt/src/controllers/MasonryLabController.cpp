#include "controllers/MasonryLabController.h"

#include <QElapsedTimer>
#include <QJSEngine>

#include <algorithm>
#include <type_traits>

#ifdef Q_OS_WIN
#ifndef NOMINMAX
#define NOMINMAX
#endif
#define PSAPI_VERSION 2
#include <windows.h>
#include <psapi.h>
#endif

namespace miaopic {

static_assert(!std::is_default_constructible_v<MasonryLabController>,
              "QML_SINGLETON 必须不可默认构造，确保 Qt 6 调用 create() 工厂方法");

MasonryLabController* MasonryLabController::s_instance = nullptr;

MasonryLabController::MasonryLabController(QObject* parent) : MasonrySourceBase(parent) {
    m_processMemoryMb = queryProcessWorkingSetMb();
}

void MasonryLabController::setSingletonInstance(MasonryLabController* instance) {
    s_instance = instance;
}

MasonryLabController* MasonryLabController::create(QQmlEngine* qmlEngine, QJSEngine* jsEngine) {
    Q_UNUSED(qmlEngine);
    Q_UNUSED(jsEngine);
    Q_ASSERT(s_instance != nullptr);
    QJSEngine::setObjectOwnership(s_instance, QJSEngine::CppOwnership);
    return s_instance;
}

void MasonryLabController::setFixtureKeys(const QStringList& keys) {
    m_fixtureKeys = keys;
}

void MasonryLabController::setColdStartMs(double ms) {
    m_coldStartMs = ms;
    m_processMemoryMb = queryProcessWorkingSetMb();
    emit metricsChanged();
}

void MasonryLabController::recompute(double containerWidth, int count, int columns,
                                     const QString& viewMode) {
    const double safeWidth = std::max(280.0, containerWidth);
    const int safeCount = std::clamp(count, 0, 1'000'000);
    const int safeCols = std::clamp(columns, 1, 16);
    const QString normalizedMode =
        (viewMode == QStringLiteral("grid")) ? QStringLiteral("grid") : QStringLiteral("masonry");

    m_containerWidth = safeWidth;
    m_targetCount = safeCount;
    m_columnCount = safeCols;
    m_viewMode = normalizedMode;

    const MiaoFfiLayoutConfig cfg{
        safeWidth,
        static_cast<uint32_t>(safeCols),
        m_gap,
        m_footerHeight,
        0.0,
    };

    QElapsedTimer timer;
    timer.start();
    QString err;
    auto buf = (normalizedMode == QStringLiteral("grid"))
                   ? LayoutBuffer::computeGrid(cfg, static_cast<uint32_t>(safeCount), &err)
                   : LayoutBuffer::computeMock(cfg, static_cast<uint32_t>(safeCount), m_seed, &err);
    const double computeMs = static_cast<double>(timer.nsecsElapsed()) / 1'000'000.0;

    if (!buf) {
        m_lastError = err;
        emit layoutUpdated();
        return;
    }

    timer.restart();
    auto idx = std::make_shared<LayoutIndex>();
    idx->build(buf->cards());
    const double buildMs = static_cast<double>(timer.nsecsElapsed()) / 1'000'000.0;

    m_buffer = std::move(buf);
    m_index = std::move(idx);
    m_rustComputeMs = computeMs;
    m_indexBuildMs = buildMs;
    m_lastError.clear();
    ++m_layoutRevision;
    m_processMemoryMb = queryProcessWorkingSetMb();

    emit layoutUpdated();
    emit metricsChanged();
}

void MasonryLabController::refreshMemoryUsage() {
    m_processMemoryMb = queryProcessWorkingSetMb();
    emit metricsChanged();
}

void MasonryLabController::setRealThumbnails(bool enabled) {
    if (m_realThumbnails != enabled) {
        m_realThumbnails = enabled;
        emit realThumbnailsChanged();
        emit cardDataChanged();
    }
}

QString MasonryLabController::thumbnailUrlForIndex(uint32_t itemIndex) const {
    if (!m_realThumbnails || m_fixtureKeys.isEmpty()) {
        return QString();
    }
    const qsizetype slot = static_cast<qsizetype>(itemIndex % static_cast<uint32_t>(m_fixtureKeys.size()));
    return QStringLiteral("image://miaopic-thumb/") + m_fixtureKeys.at(slot);
}

double MasonryLabController::queryProcessWorkingSetMb() {
#ifdef Q_OS_WIN
    PROCESS_MEMORY_COUNTERS pmc{};
    if (GetProcessMemoryInfo(GetCurrentProcess(), &pmc, sizeof(pmc))) {
        return static_cast<double>(pmc.WorkingSetSize) / (1024.0 * 1024.0);
    }
#endif
    return 0.0;
}

}  // namespace miaopic
