// mzxpack_core — Pymz native packaging core (C++20, zero dependencies).
//
// Byte-level hot paths shared by the mzxpack CLI and the Rust engine via
// the stable C ABI in pymz_native.h:
//
//   - SHA-256 (files and byte ranges)
//   - MZXL v1 container pack / verify / metadata parse
//   - ELF header validation (64-bit LE, ET_DYN, machine)
//
// The MZXL 1 container layout is byte-compatible with the reference
// implementation in crossberry-in/mozhi (verified against the shipped
// mozhi-cb/input artifact):
//
//   0    4   magic "MZXL"        36   8   total file size
//   4    2   format version      44   8   metadata offset (= 160)
//   6    2   module ABI stamp    52   4   metadata size
//   8    4   header size (160)   56   8   payload offset
//   12  24   platform, NUL pad   64   8   payload size
//   72  32   SHA-256(payload)    104 32   SHA-256([0,104) ++ [136,total))
//   136 24   reserved zero       160 ..  metadata JSON, then payload
//
// Error handling: every operation returns a result struct with `ok` and
// a human-readable `error`; no exceptions escape (parsers use
// std::optional-style probing), so the C boundary is noexcept-safe.

#ifndef MZXPACK_CORE_H
#define MZXPACK_CORE_H

#include <array>
#include <cstddef>
#include <cstdint>
#include <string>
#include <string_view>
#include <vector>

namespace mzxpack {

// ---------------------------------------------------------------- sha256

struct Sha256 {
    std::array<uint32_t, 8> state{};
    uint64_t total_bytes = 0;
    std::array<uint8_t, 64> buffer{};
    size_t buffer_len = 0;

    Sha256();
    void compress(const uint8_t* chunk);
    void update(const uint8_t* data, size_t length);
    void update(std::string_view text);
    std::array<uint8_t, 32> finish();
};

std::string hex(const std::array<uint8_t, 32>& digest);
std::array<uint8_t, 32> sha256_bytes(const uint8_t* data, size_t length);

// ------------------------------------------------------------------ files

struct Blob {
    std::vector<uint8_t> bytes;
    bool ok = false;
};

Blob read_file(const char* path);
bool write_file(const char* path, const std::vector<uint8_t>& bytes);

// ------------------------------------------------------------- container

constexpr size_t kHeader = 160;
constexpr size_t kPlatformField = 24;
constexpr size_t kMaxMetadata = 64 * 1024;
constexpr size_t kMaxPayload = 64ull * 1024 * 1024;

struct Export {
    std::string name;
    int arity = 0;
};

struct MzxMeta {
    std::string name;
    std::string version;
    std::string module;
    std::string platform;
    int abi = 1;
    std::vector<Export> exports;
};

struct PackResult {
    bool ok = false;
    std::string error;
    std::vector<uint8_t> bytes;
};

// Validate inputs and build a canonical MZXL container blob.
PackResult pack_container(const std::vector<uint8_t>& payload,
                           const MzxMeta& meta);

struct VerifyResult {
    bool ok = false;
    std::string error;             // set when !ok
    uint32_t format_version = 0;
    uint32_t abi = 0;
    std::string platform;
    uint64_t payload_size = 0;
    std::string payload_sha256;    // hex
    std::string container_sha256;  // hex
    MzxMeta meta;                  // name/version/module from metadata JSON
};

// Full structural + checksum verification of an in-memory container.
VerifyResult verify_container(const std::vector<uint8_t>& data);

// Tolerant extraction of name/version/module/abi/exports from the
// compact metadata JSON produced by pack_container (and the reference
// implementation). Returns false when the metadata is not parseable.
bool parse_metadata(std::string_view json, MzxMeta& out);

bool valid_name(std::string_view name);

// ------------------------------------------------------------------- elf

struct ElfCheck {
    bool ok = false;
    std::string error;
    bool is_64 = false;
    bool little_endian = false;
    uint16_t elf_type = 0;
    uint16_t machine = 0;
};

ElfCheck read_elf(const std::vector<uint8_t>& data);

// Expected machine codes: "aarch64" -> 183, "x86-64" -> 62.
bool machine_code(std::string_view arch, uint16_t& out);

}  // namespace mzxpack

#endif  // MZXPACK_CORE_H
