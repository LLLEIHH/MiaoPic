#include "layout/LayoutIndex.h"

#include <algorithm>
#include <limits>
#include <numeric>

#include "bridge/EngineHandle.h"

namespace miaopic {

LayoutBuffer::~LayoutBuffer() {
    if (m_handle != nullptr) {
        miaopic_layout_destroy(m_handle);
        m_handle = nullptr;
    }
}

std::shared_ptr<LayoutBuffer> LayoutBuffer::compute(const MiaoFfiLayoutConfig& config,
                                                    std::span<const double> aspectRatios,
                                                    QString* outError) {
    MiaoFfiLayoutView view =
        miaopic_layout_compute(config, aspectRatios.empty() ? nullptr : aspectRatios.data(),
                               aspectRatios.size());
    return fromView(view, outError);
}

std::shared_ptr<LayoutBuffer> LayoutBuffer::computeMock(const MiaoFfiLayoutConfig& config,
                                                        uint32_t count, uint64_t seed,
                                                        QString* outError) {
    MiaoFfiLayoutView view = miaopic_layout_compute_mock(config, count, seed);
    return fromView(view, outError);
}

std::shared_ptr<LayoutBuffer> LayoutBuffer::computeGrid(const MiaoFfiLayoutConfig& config,
                                                        uint32_t count,
                                                        QString* outError) {
    MiaoFfiLayoutView view = miaopic_layout_compute_grid(config, count);
    return fromView(view, outError);
}

std::shared_ptr<LayoutBuffer> LayoutBuffer::computeAdaptive(const MiaoFfiLayoutConfig& config,
                                                            std::span<const double> aspectRatios,
                                                            QString* outError) {
    MiaoFfiLayoutView view = miaopic_layout_compute_adaptive(
        config, aspectRatios.empty() ? nullptr : aspectRatios.data(), aspectRatios.size());
    return fromView(view, outError);
}

std::shared_ptr<LayoutBuffer> LayoutBuffer::fromView(MiaoFfiLayoutView view, QString* outError) {
    const FfiCallResult status = FfiCallResult::takeRaw(view.status);
    if (!status.isOk()) {
        if (view.handle != nullptr) {
            miaopic_layout_destroy(view.handle);
        }
        if (outError != nullptr) {
            *outError = status.codeStr + QStringLiteral(": ") + status.message;
        }
        return nullptr;
    }

    auto buf = std::make_shared<LayoutBuffer>();
    buf->m_handle = view.handle;
    buf->m_totalCount = 0;
    buf->m_columnCount = view.column_count;
    buf->m_logicalHeight = view.logical_height;
    buf->m_columnWidth = view.column_width;
    buf->m_footerHeight = view.footer_height;
    buf->m_subFoldersOffsetY = view.sub_folders_offset_y;

    if (view.data_ptr != nullptr && view.total_count > 0 &&
        view.byte_len == static_cast<size_t>(view.total_count) * sizeof(LayoutCard)) {
        const auto* ptr = reinterpret_cast<const LayoutCard*>(view.data_ptr);
        buf->m_cards = std::span<const LayoutCard>(ptr, view.total_count);
        buf->m_totalCount = view.total_count;
    }
    return buf;
}

void LayoutIndex::clear() {
    m_order.clear();
    m_bottoms.clear();
    m_prefixMaxBottom.clear();
}

void LayoutIndex::build(std::span<const LayoutCard> cards) {
    const size_t n = cards.size();
    m_order.resize(n);
    std::iota(m_order.begin(), m_order.end(), 0U);

    std::sort(m_order.begin(), m_order.end(), [cards](uint32_t a, uint32_t b) {
        const float ya = cards[a].y;
        const float yb = cards[b].y;
        return ya == yb ? a < b : ya < yb;
    });

    m_bottoms.resize(n);
    m_prefixMaxBottom.resize(n);

    float runningMax = -std::numeric_limits<float>::infinity();
    for (size_t i = 0; i < n; ++i) {
        const LayoutCard& c = cards[m_order[i]];
        const float bottom = c.y + c.h;
        m_bottoms[i] = bottom;
        if (bottom > runningMax) {
            runningMax = bottom;
        }
        m_prefixMaxBottom[i] = runningMax;
    }
}

void LayoutIndex::queryVisible(std::span<const LayoutCard> cards, double yTop, double yBottom,
                               std::vector<uint32_t>& outCardIndices) const {
    outCardIndices.clear();
    const size_t n = m_order.size();
    if (n == 0 || cards.size() != n || !(yBottom >= yTop)) {
        return;
    }

    // 下界：首个 prefixMaxBottom[i] >= yTop 的位置
    const auto loIt = std::lower_bound(m_prefixMaxBottom.begin(), m_prefixMaxBottom.end(), yTop,
                                       [](float v, double target) {
                                           return static_cast<double>(v) < target;
                                       });
    const size_t start = static_cast<size_t>(loIt - m_prefixMaxBottom.begin());
    if (start >= n) {
        return;
    }

    // 上界：最后一个 card.y <= yBottom 的位置之后
    const auto hiIt = std::upper_bound(
        m_order.begin() + static_cast<ptrdiff_t>(start), m_order.end(), yBottom,
        [cards](double target, uint32_t cardIdx) {
            return target < static_cast<double>(cards[cardIdx].y);
        });
    const size_t end = static_cast<size_t>(hiIt - m_order.begin());

    for (size_t i = start; i < end; ++i) {
        if (static_cast<double>(m_bottoms[i]) >= yTop) {
            outCardIndices.push_back(m_order[i]);
        }
    }
}

int32_t LayoutIndex::hitTest(std::span<const LayoutCard> cards, double x, double y) const {
    const size_t n = m_order.size();
    if (n == 0 || cards.size() != n) {
        return -1;
    }

    const auto loIt = std::lower_bound(m_prefixMaxBottom.begin(), m_prefixMaxBottom.end(), y,
                                       [](float v, double target) {
                                           return static_cast<double>(v) < target;
                                       });
    const size_t start = static_cast<size_t>(loIt - m_prefixMaxBottom.begin());
    if (start >= n) {
        return -1;
    }

    const auto hiIt = std::upper_bound(
        m_order.begin() + static_cast<ptrdiff_t>(start), m_order.end(), y,
        [cards](double target, uint32_t cardIdx) {
            return target < static_cast<double>(cards[cardIdx].y);
        });
    const size_t end = static_cast<size_t>(hiIt - m_order.begin());

    for (size_t i = start; i < end; ++i) {
        if (static_cast<double>(m_bottoms[i]) < y) {
            continue;
        }
        const LayoutCard& c = cards[m_order[i]];
        if (x >= static_cast<double>(c.x) && x <= static_cast<double>(c.x + c.w) &&
            y >= static_cast<double>(c.y) && y <= static_cast<double>(c.y + c.h)) {
            return static_cast<int32_t>(c.itemIndex);
        }
    }
    return -1;
}

void LayoutIndex::queryRect(std::span<const LayoutCard> cards, double x1, double y1, double x2,
                            double y2, std::vector<uint32_t>& outCardIndices) const {
    outCardIndices.clear();
    const double minX = std::min(x1, x2);
    const double maxX = std::max(x1, x2);
    const double minY = std::min(y1, y2);
    const double maxY = std::max(y1, y2);

    const size_t n = m_order.size();
    if (n == 0 || cards.size() != n) {
        return;
    }

    const auto loIt = std::lower_bound(m_prefixMaxBottom.begin(), m_prefixMaxBottom.end(), minY,
                                       [](float v, double target) {
                                           return static_cast<double>(v) < target;
                                       });
    const size_t start = static_cast<size_t>(loIt - m_prefixMaxBottom.begin());
    if (start >= n) {
        return;
    }

    const auto hiIt = std::upper_bound(
        m_order.begin() + static_cast<ptrdiff_t>(start), m_order.end(), maxY,
        [cards](double target, uint32_t cardIdx) {
            return target < static_cast<double>(cards[cardIdx].y);
        });
    const size_t end = static_cast<size_t>(hiIt - m_order.begin());

    for (size_t i = start; i < end; ++i) {
        if (static_cast<double>(m_bottoms[i]) < minY) {
            continue;
        }
        const LayoutCard& c = cards[m_order[i]];
        if (static_cast<double>(c.x + c.w) >= minX && static_cast<double>(c.x) <= maxX) {
            outCardIndices.push_back(m_order[i]);
        }
    }
}

}  // namespace miaopic
