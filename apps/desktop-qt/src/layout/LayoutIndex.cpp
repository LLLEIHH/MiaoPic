#include "layout/LayoutIndex.h"

#include <algorithm>
#include <cmath>
#include <limits>
#include <numeric>

#include "bridge/EngineHandle.h"

namespace miaopic {

namespace {

void filterExactMinBottom(std::span<const LayoutCard> cards, double minY,
                          std::vector<uint32_t>& out) {
    out.erase(std::remove_if(out.begin(), out.end(),
                             [cards, minY](uint32_t idx) {
                                 return static_cast<double>(cards[idx].y + cards[idx].h) < minY;
                             }),
              out.end());
}

}  // namespace

LayoutBuffer::~LayoutBuffer() {
    if (m_handle != nullptr) {
        miaopic_layout_destroy(m_handle);
        m_handle = nullptr;
    }
}

std::shared_ptr<LayoutBuffer> LayoutBuffer::compute(const MiaoFfiLayoutConfig& config,
                                                    std::span<const double> aspectRatios,
                                                    QString* outError) {
    return fromView(
        miaopic_layout_compute(config, aspectRatios.empty() ? nullptr : aspectRatios.data(),
                               aspectRatios.size()),
        outError);
}

std::shared_ptr<LayoutBuffer> LayoutBuffer::computeMock(const MiaoFfiLayoutConfig& config,
                                                        uint32_t count, uint64_t seed,
                                                        QString* outError) {
    return fromView(miaopic_layout_compute_mock(config, count, seed), outError);
}

std::shared_ptr<LayoutBuffer> LayoutBuffer::computeGrid(const MiaoFfiLayoutConfig& config,
                                                        uint32_t count, QString* outError) {
    return fromView(miaopic_layout_compute_grid(config, count), outError);
}

std::shared_ptr<LayoutBuffer> LayoutBuffer::computeAdaptive(const MiaoFfiLayoutConfig& config,
                                                            std::span<const double> aspectRatios,
                                                            QString* outError) {
    return fromView(miaopic_layout_compute_adaptive(
                        config, aspectRatios.empty() ? nullptr : aspectRatios.data(),
                        aspectRatios.size()),
                    outError);
}

std::shared_ptr<LayoutBuffer> LayoutBuffer::fromView(MiaoFfiLayoutView view, QString* outError) {
    const FfiCallResult status = FfiCallResult::takeRaw(view.status);
    if (!status.isOk()) {
        if (view.handle != nullptr) miaopic_layout_destroy(view.handle);
        if (outError != nullptr) *outError = status.codeStr + QStringLiteral(": ") + status.message;
        return nullptr;
    }
    auto buf = std::make_shared<LayoutBuffer>();
    buf->m_handle = view.handle;
    buf->m_columnCount = view.column_count;
    buf->m_logicalHeight = view.logical_height;
    buf->m_columnWidth = view.column_width;
    buf->m_footerHeight = view.footer_height;
    buf->m_subFoldersOffsetY = view.sub_folders_offset_y;

    if (view.data_ptr != nullptr && view.total_count > 0 &&
        view.byte_len == static_cast<size_t>(view.total_count) * sizeof(LayoutCard)) {
        buf->m_cards = std::span<const LayoutCard>(
            reinterpret_cast<const LayoutCard*>(view.data_ptr), view.total_count);
        buf->m_totalCount = view.total_count;
    }
    return buf;
}

void LayoutIndex::clear() {
    m_order.clear();
    m_bottoms.clear();
    m_segMaxBottom.clear();
}

void LayoutIndex::buildSegNode(size_t node, size_t l, size_t r) {
    if (l == r) {
        m_segMaxBottom[node] = m_bottoms[l];
        return;
    }
    const size_t mid = l + ((r - l) >> 1);
    const size_t leftNode = node << 1;
    buildSegNode(leftNode, l, mid);
    buildSegNode(leftNode | 1U, mid + 1, r);
    m_segMaxBottom[node] = std::max(m_segMaxBottom[leftNode], m_segMaxBottom[leftNode | 1U]);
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
    for (size_t i = 0; i < n; ++i) {
        const LayoutCard& c = cards[m_order[i]];
        m_bottoms[i] = c.y + c.h;
    }
    if (n == 0) {
        m_segMaxBottom.clear();
        return;
    }
    m_segMaxBottom.assign(n * 4, -std::numeric_limits<float>::infinity());
    buildSegNode(1, 0, n - 1);
}

bool LayoutIndex::computeVerticalRange(std::span<const LayoutCard> cards, double minY, double maxY,
                                       VerticalRange* out) const {
    const size_t n = m_order.size();
    if (n == 0 || cards.size() != n) return false;
    const auto hiIt = std::upper_bound(
        m_order.begin(), m_order.end(), maxY, [cards](double target, uint32_t cardIdx) {
            return target < static_cast<double>(cards[cardIdx].y);
        });
    const size_t end = static_cast<size_t>(hiIt - m_order.begin());
    if (end == 0) return false;

    // 向下取 float 下界确保不因 double->float 向上舍入漏掉边界贴合卡片
    const float fMinY = static_cast<float>(minY);
    out->end = end;
    out->minBottom = (static_cast<double>(fMinY) > minY)
                         ? std::nextafter(fMinY, -std::numeric_limits<float>::infinity())
                         : fMinY;
    return true;
}

template <typename LeafFn>
void LayoutIndex::visitSegRange(size_t node, size_t l, size_t r, size_t ql, size_t qr,
                                float minBottom, const LeafFn& onLeaf) const {
    if (l > qr || r < ql || m_segMaxBottom[node] < minBottom) return;
    if (l == r) {
        onLeaf(m_order[l]);
        return;
    }
    const size_t mid = l + ((r - l) >> 1);
    const size_t leftNode = node << 1;
    if (ql <= mid) visitSegRange(leftNode, l, mid, ql, qr, minBottom, onLeaf);
    if (qr > mid) visitSegRange(leftNode | 1U, mid + 1, r, ql, qr, minBottom, onLeaf);
}

int32_t LayoutIndex::hitTestSeg(size_t node, size_t l, size_t r, size_t ql, size_t qr,
                                float minBottom, std::span<const LayoutCard> cards, double x,
                                double y) const {
    if (l > qr || r < ql || m_segMaxBottom[node] < minBottom) return -1;
    if (l == r) {
        const LayoutCard& c = cards[m_order[l]];
        if (x >= static_cast<double>(c.x) && x <= static_cast<double>(c.x + c.w) &&
            y >= static_cast<double>(c.y) && y <= static_cast<double>(c.y + c.h)) {
            return static_cast<int32_t>(c.itemIndex);
        }
        return -1;
    }
    const size_t mid = l + ((r - l) >> 1);
    const size_t leftNode = node << 1;
    if (ql <= mid) {
        if (const int32_t hit = hitTestSeg(leftNode, l, mid, ql, qr, minBottom, cards, x, y);
            hit >= 0) {
            return hit;
        }
    }
    if (qr > mid) return hitTestSeg(leftNode | 1U, mid + 1, r, ql, qr, minBottom, cards, x, y);
    return -1;
}

void LayoutIndex::queryVisible(std::span<const LayoutCard> cards, double yTop, double yBottom,
                               std::vector<uint32_t>& outCardIndices) const {
    outCardIndices.clear();
    if (!std::isfinite(yTop) || !std::isfinite(yBottom) || !(yBottom >= yTop)) return;
    VerticalRange vr;
    if (!computeVerticalRange(cards, yTop, yBottom, &vr)) return;
    visitSegRange(1, 0, m_order.size() - 1, 0, vr.end - 1, vr.minBottom,
                  [&outCardIndices](uint32_t cardIdx) { outCardIndices.push_back(cardIdx); });
    filterExactMinBottom(cards, yTop, outCardIndices);
}

int32_t LayoutIndex::hitTest(std::span<const LayoutCard> cards, double x, double y) const {
    if (!std::isfinite(x) || !std::isfinite(y)) return -1;
    VerticalRange vr;
    if (!computeVerticalRange(cards, y, y, &vr)) return -1;
    return hitTestSeg(1, 0, m_order.size() - 1, 0, vr.end - 1, vr.minBottom, cards, x, y);
}

void LayoutIndex::queryRect(std::span<const LayoutCard> cards, double x1, double y1, double x2,
                            double y2, std::vector<uint32_t>& outCardIndices) const {
    outCardIndices.clear();
    if (!std::isfinite(x1) || !std::isfinite(y1) || !std::isfinite(x2) || !std::isfinite(y2)) {
        return;
    }
    const double minX = std::min(x1, x2);
    const double maxX = std::max(x1, x2);
    const double minY = std::min(y1, y2);
    const double maxY = std::max(y1, y2);
    VerticalRange vr;
    if (!computeVerticalRange(cards, minY, maxY, &vr)) return;
    visitSegRange(1, 0, m_order.size() - 1, 0, vr.end - 1, vr.minBottom,
                  [cards, minX, maxX, &outCardIndices](uint32_t cardIdx) {
                      const LayoutCard& c = cards[cardIdx];
                      if (static_cast<double>(c.x + c.w) >= minX &&
                          static_cast<double>(c.x) <= maxX) {
                          outCardIndices.push_back(cardIdx);
                      }
                  });
    filterExactMinBottom(cards, minY, outCardIndices);
}

}  // namespace miaopic
