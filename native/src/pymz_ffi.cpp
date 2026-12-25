// FFI implementation: thin, noexcept-safe C wrappers over mzxpack core.
// The only unsafe surface the Rust engine touches; kept deliberately
// small and reviewed. All Rust-visible failures are expressed as result
// codes + error strings, never as C++ exceptions or aborts.

#include "pymz_native.h"
#include "mzxpack_core.h"

#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

namespace {

void set_error(char* err, size_t err_len, const std::string& message) {
    if (err == nullptr || err_len == 0) return;
    std::snprintf(err, err_len, "%s", message.c_str());
}

void copy_bounded(char* destination, size_t capacity, const std::string& value) {
    if (capacity == 0) return;
    std::snprintf(destination, capacity, "%s", value.c_str());
}

int io_result(const mzxpack::Blob& blob, const char* path, char* err,
              size_t err_len, const char* what) {
    if (!blob.ok) {
        set_error(err, err_len, std::string("cannot read ") + what + ": " + path);
        return PYMZ_IO_ERROR;
    }
    return PYMZ_OK;
}

void fill_info(pymz_mzx_info* out, const mzxpack::VerifyResult& result) {
    std::memset(out, 0, sizeof *out);
    out->abi_version = PYMZ_NATIVE_ABI_VERSION;
    out->verified = result.ok ? 1 : 0;
    out->format_version = result.format_version;
    out->abi_stamp = result.abi;
    out->payload_size = result.payload_size;
    out->total_size = 0;  // callers set the real container size
    copy_bounded(out->platform, sizeof out->platform, result.platform);
    copy_bounded(out->name, sizeof out->name, result.meta.name);
    copy_bounded(out->version, sizeof out->version, result.meta.version);
    copy_bounded(out->module, sizeof out->module, result.meta.module);
    copy_bounded(out->payload_sha256, sizeof out->payload_sha256, result.payload_sha256);
    copy_bounded(out->container_sha256, sizeof out->container_sha256,
                 result.container_sha256);
    out->export_count = static_cast<int32_t>(result.meta.exports.size());
}

}  // namespace

extern "C" {

int pymz_native_abi_version(void) {
    return PYMZ_NATIVE_ABI_VERSION;
}

const char* pymz_native_version(void) {
    return "pymz-native 1.0 (mzxpack core 1.0, C++20)";
}

int pymz_hash_file(const char* path, char out_hex[65], char* err, size_t err_len) {
    if (path == nullptr) {
        set_error(err, err_len, "null path");
        return PYMZ_IO_ERROR;
    }
    mzxpack::Blob blob = mzxpack::read_file(path);
    int rc = io_result(blob, path, err, err_len, "file");
    if (rc != PYMZ_OK) return rc;
    std::snprintf(out_hex, 65, "%s",
                  mzxpack::hex(mzxpack::sha256_bytes(blob.bytes.data(),
                                                     blob.bytes.size())).c_str());
    return PYMZ_OK;
}

int pymz_hash_bytes(const uint8_t* data, size_t len, char out_hex[65]) {
    if (data == nullptr && len > 0) return PYMZ_IO_ERROR;
    std::snprintf(out_hex, 65, "%s",
                  mzxpack::hex(mzxpack::sha256_bytes(data, len)).c_str());
    return PYMZ_OK;
}

int pymz_verify_file(const char* path, pymz_mzx_info* out, char* err,
                     size_t err_len) {
    if (path == nullptr) {
        set_error(err, err_len, "null path");
        return PYMZ_IO_ERROR;
    }
    mzxpack::Blob blob = mzxpack::read_file(path);
    int rc = io_result(blob, path, err, err_len, "container");
    if (rc != PYMZ_OK) return rc;
    mzxpack::VerifyResult result = mzxpack::verify_container(blob.bytes);
    if (!result.ok) {
        if (out != nullptr) fill_info(out, result);
        set_error(err, err_len, result.error);
        return PYMZ_FAIL;
    }
    if (out != nullptr) {
        fill_info(out, result);
        out->total_size = blob.bytes.size();
    }
    return PYMZ_OK;
}

int pymz_verify_bytes(const uint8_t* data, size_t len, pymz_mzx_info* out,
                      char* err, size_t err_len) {
    if (data == nullptr && len > 0) {
        set_error(err, err_len, "null data");
        return PYMZ_IO_ERROR;
    }
    std::vector<uint8_t> bytes(data, data + len);
    mzxpack::VerifyResult result = mzxpack::verify_container(bytes);
    if (!result.ok) {
        if (out != nullptr) fill_info(out, result);
        set_error(err, err_len, result.error);
        return PYMZ_FAIL;
    }
    if (out != nullptr) {
        fill_info(out, result);
        out->total_size = len;
    }
    return PYMZ_OK;
}

int pymz_pack_file(const char* payload_path, const char* out_path,
                   const char* name, const char* version, const char* module,
                   const char* platform, uint32_t abi_stamp,
                   const char* const* export_names, const int32_t* arities,
                   size_t export_count, char* err, size_t err_len) {
    if (payload_path == nullptr || out_path == nullptr || name == nullptr ||
        version == nullptr || module == nullptr || platform == nullptr) {
        set_error(err, err_len, "null argument");
        return PYMZ_IO_ERROR;
    }
    mzxpack::Blob payload = mzxpack::read_file(payload_path);
    int rc = io_result(payload, payload_path, err, err_len, "payload");
    if (rc != PYMZ_OK) return rc;

    mzxpack::MzxMeta meta;
    meta.name = name;
    meta.version = version;
    meta.module = module;
    meta.platform = platform;
    meta.abi = static_cast<int>(abi_stamp);
    for (size_t i = 0; i < export_count; ++i) {
        mzxpack::Export entry;
        entry.name = export_names[i] != nullptr ? export_names[i] : "";
        entry.arity = arities != nullptr ? static_cast<int>(arities[i]) : 0;
        meta.exports.push_back(std::move(entry));
    }

    mzxpack::PackResult packed = mzxpack::pack_container(payload.bytes, meta);
    if (!packed.ok) {
        set_error(err, err_len, packed.error);
        return PYMZ_FAIL;
    }
    if (!mzxpack::write_file(out_path, packed.bytes)) {
        set_error(err, err_len, std::string("cannot write: ") + out_path);
        return PYMZ_IO_ERROR;
    }
    return PYMZ_OK;
}

int pymz_elf_check_file(const char* path, const char* arch,
                        pymz_elf_info* out, char* err, size_t err_len) {
    if (path == nullptr || arch == nullptr) {
        set_error(err, err_len, "null argument");
        return PYMZ_IO_ERROR;
    }
    mzxpack::Blob blob = mzxpack::read_file(path);
    int rc = io_result(blob, path, err, err_len, "ELF");
    if (rc != PYMZ_OK) return rc;
    mzxpack::ElfCheck check = mzxpack::read_elf(blob.bytes);
    if (out != nullptr) {
        std::memset(out, 0, sizeof *out);
        out->abi_version = PYMZ_NATIVE_ABI_VERSION;
        out->is_64 = check.is_64 ? 1 : 0;
        out->little_endian = check.little_endian ? 1 : 0;
        out->elf_type = check.elf_type;
        out->machine = check.machine;
    }
    if (!check.ok) {
        set_error(err, err_len, check.error);
        return PYMZ_FAIL;
    }
    uint16_t want = 0;
    if (!mzxpack::machine_code(arch, want)) {
        set_error(err, err_len, "unknown machine name (use aarch64 or x86-64)");
        return PYMZ_FAIL;
    }
    if (check.elf_type != 3) {
        set_error(err, err_len, "expected ET_DYN shared object");
        return PYMZ_FAIL;
    }
    if (check.machine != want) {
        set_error(err, err_len, "ELF machine does not match the requested target");
        return PYMZ_FAIL;
    }
    return PYMZ_OK;
}

}  // extern "C"
