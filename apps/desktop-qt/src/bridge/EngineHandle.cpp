#include "bridge/EngineHandle.h"

namespace miaopic {

FfiCallResult FfiCallResult::takeRaw(MiaoFfiResult raw) {
    struct RawResultGuard {
        MiaoFfiResult res;
        ~RawResultGuard() { miaopic_ffi_result_free(res); }
    } guard{raw};

    FfiCallResult out;
    out.code = raw.code;
    if (raw.code_str != nullptr) {
        out.codeStr = QString::fromUtf8(raw.code_str);
    }
    if (raw.message != nullptr) {
        out.message = QString::fromUtf8(raw.message);
    }
    if (raw.payload_json != nullptr) {
        out.payloadJsonUtf8 = QByteArray(raw.payload_json);
    }
    return out;
}

EngineHandle::~EngineHandle() {
    shutdown();
}

EngineHandle::EngineHandle(EngineHandle&& other) noexcept
    : m_handle(other.m_handle) {
    other.m_handle = nullptr;
}

EngineHandle& EngineHandle::operator=(EngineHandle&& other) noexcept {
    if (this != &other) {
        shutdown();
        m_handle = other.m_handle;
        other.m_handle = nullptr;
    }
    return *this;
}

FfiCallResult EngineHandle::initialize() {
    if (m_handle != nullptr) {
        return FfiCallResult{MiaoFfiErrorCode_Ok, QStringLiteral("OK"), {}, {}};
    }
    MiaoEngineHandle* rawHandle = nullptr;
    const FfiCallResult res = FfiCallResult::takeRaw(miaopic_engine_create(&rawHandle));
    if (res.isOk()) {
        m_handle = rawHandle;
    }
    return res;
}

void EngineHandle::shutdown() {
    if (m_handle != nullptr) {
        MiaoEngineHandle* toDestroy = m_handle;
        m_handle = nullptr;
        const MiaoFfiResult rawRes = miaopic_engine_destroy(toDestroy);
        miaopic_ffi_result_free(rawRes);
    }
}

QString EngineHandle::ffiVersion() {
    const char* ver = miaopic_ffi_version();
    return ver != nullptr ? QString::fromUtf8(ver) : QStringLiteral("unknown");
}

}  // namespace miaopic
