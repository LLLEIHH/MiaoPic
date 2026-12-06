#pragma once

#include <QByteArray>
#include <QString>

#include "miaopic_ffi.h"

namespace miaopic {

/// FFI 调用结果的 C++ 值类型（零转码拷贝原始 UTF-8 JSON 并立即释放 Rust 堆内存）。
struct FfiCallResult {
    MiaoFfiErrorCode code = MiaoFfiErrorCode_Ok;
    QString codeStr;
    QString message;
    QByteArray payloadJsonUtf8;

    [[nodiscard]] bool isOk() const noexcept { return code == MiaoFfiErrorCode_Ok; }

    /// 接管并立即释放 Rust 返回的原始 `MiaoFfiResult`。
    static FfiCallResult takeRaw(MiaoFfiResult raw);
};

/// `MiaoEngineHandle*` 的 RAII 生命周期封装。
///
/// 析构或调用 `shutdown()` 时同步关闭 Rust Tokio 运行时，确保后续不再有任何后台回调触发。
class EngineHandle {
public:
    EngineHandle() = default;
    ~EngineHandle();

    EngineHandle(const EngineHandle&) = delete;
    EngineHandle& operator=(const EngineHandle&) = delete;

    EngineHandle(EngineHandle&& other) noexcept;
    EngineHandle& operator=(EngineHandle&& other) noexcept;

    /// 初始化 Rust 引擎句柄。
    FfiCallResult initialize();

    /// 优雅关闭并销毁引擎句柄（幂等）。
    void shutdown();

    [[nodiscard]] bool isValid() const noexcept { return m_handle != nullptr; }
    [[nodiscard]] const MiaoEngineHandle* raw() const noexcept { return m_handle; }
    [[nodiscard]] static QString ffiVersion();

private:
    MiaoEngineHandle* m_handle = nullptr;
};

}  // namespace miaopic
