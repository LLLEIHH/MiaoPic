#pragma once

#include <QString>

#include <cstdint>
#include <memory>
#include <span>
#include <vector>

#include "miaopic_ffi.h"

namespace miaopic {

/// 与 Rust `miaopic-core::layout::pack` 20 Bytes/项小端契约逐字节对齐的只读卡片视图。
struct LayoutCard {
    uint32_t itemIndex;
    float x;
    float y;
    float w;
    float h;
};

static_assert(sizeof(LayoutCard) == 20, "LayoutCard 必须严格为 20 字节");
static_assert(alignof(LayoutCard) == 4, "LayoutCard 必须按 4 字节对齐");

/// Rust `MiaoLayoutHandle*` 的 RAII 零拷贝持有器。
class LayoutBuffer final {
public:
    LayoutBuffer() = default;
    ~LayoutBuffer();

    LayoutBuffer(const LayoutBuffer&) = delete;
    LayoutBuffer& operator=(const LayoutBuffer&) = delete;

    static std::shared_ptr<LayoutBuffer> compute(const MiaoFfiLayoutConfig& config,
                                                 std::span<const double> aspectRatios,
                                                 QString* outError = nullptr);

    static std::shared_ptr<LayoutBuffer> computeMock(const MiaoFfiLayoutConfig& config,
                                                     uint32_t count, uint64_t seed,
                                                     QString* outError = nullptr);

    static std::shared_ptr<LayoutBuffer> computeGrid(const MiaoFfiLayoutConfig& config,
                                                     uint32_t count,
                                                     QString* outError = nullptr);

    static std::shared_ptr<LayoutBuffer> computeAdaptive(const MiaoFfiLayoutConfig& config,
                                                         std::span<const double> aspectRatios,
                                                         QString* outError = nullptr);

    [[nodiscard]] std::span<const LayoutCard> cards() const noexcept { return m_cards; }
    [[nodiscard]] uint32_t totalCount() const noexcept { return m_totalCount; }
    [[nodiscard]] uint32_t columnCount() const noexcept { return m_columnCount; }
    [[nodiscard]] double logicalHeight() const noexcept { return m_logicalHeight; }
    [[nodiscard]] double columnWidth() const noexcept { return m_columnWidth; }
    [[nodiscard]] double footerHeight() const noexcept { return m_footerHeight; }
    [[nodiscard]] double subFoldersOffsetY() const noexcept { return m_subFoldersOffsetY; }

private:
    static std::shared_ptr<LayoutBuffer> fromView(MiaoFfiLayoutView view, QString* outError);

    MiaoLayoutHandle* m_handle = nullptr;
    std::span<const LayoutCard> m_cards;
    uint32_t m_totalCount = 0;
    uint32_t m_columnCount = 0;
    double m_logicalHeight = 0.0;
    double m_columnWidth = 0.0;
    double m_footerHeight = 0.0;
    double m_subFoldersOffsetY = 0.0;
};

/// 确定性瀑布流 O(log N) 视口裁剪与空间命中索引（复刻并加速 v1 `LayoutIndex`）。
///
/// 维护按 `y` 升序排列的间接索引 `m_order` 及单调不减的前缀最大底边 `m_prefixMaxBottom`，
/// 确保即使存在数千 px 的超长竖图（1:32）也能零漏检、O(log N + k) 返回精确可见集。
class LayoutIndex final {
public:
    void clear();
    void build(std::span<const LayoutCard> cards);

    [[nodiscard]] uint32_t totalCount() const noexcept {
        return static_cast<uint32_t>(m_order.size());
    }

    /// 查询所有与垂直区间 `[yTop, yBottom]` 相交的卡片下标（写入复用缓冲，零额外堆分配）。
    void queryVisible(std::span<const LayoutCard> cards, double yTop, double yBottom,
                      std::vector<uint32_t>& outCardIndices) const;

    /// O(log N + k) 点命中测试：返回命中卡片的 `itemIndex`，未命中返回 `-1`。
    [[nodiscard]] int32_t hitTest(std::span<const LayoutCard> cards, double x, double y) const;

    /// O(log N + k) 矩形框选查询（为 Step 1.3 橡皮筋框选预留）。
    void queryRect(std::span<const LayoutCard> cards, double x1, double y1, double x2, double y2,
                   std::vector<uint32_t>& outCardIndices) const;

private:
    std::vector<uint32_t> m_order;
    std::vector<float> m_bottoms;
    std::vector<float> m_prefixMaxBottom;
};

}  // namespace miaopic
