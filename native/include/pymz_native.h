// pymz_native — stable C ABI between the Rust engine and the C++20
// backend (mzxpack core). This header is the contract: changes require
// a new PYMZ_NATIVE_ABI_VERSION.
//
// Ownership and safety rules:
//   - All buffers are owned by the caller.
//   - Every function returns 0 (ok), 1 (verification/format failure),
//     or 2 (IO/system error). On non-zero, `err` (when non-null and
//     err_len > 0) receives a NUL-terminated human-readable message;
//     truncation is safe (never reads/writes past err_len).
//   - No function panics, throws, allocates unbounded memory, or
//     executes code from any input file.
//   - Fixed-width types only; struct layout is C-compatible.

#ifndef PYMZ_NATIVE_H
#define PYMZ_NATIVE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define PYMZ_NATIVE_ABI_VERSION 1

/* Result codes shared by every call. */
#define PYMZ_OK 0
#define PYMZ_FAIL 1
#define PYMZ_IO_ERROR 2

/* Verified container summary. Fixed-size copies; strings are
   NUL-terminated. `abi_version` must equal PYMZ_NATIVE_ABI_VERSION when
   the caller and library agree. */
typedef struct {
    int32_t abi_version;
    int32_t verified; /* 1 when payload + container checksums match */
    uint32_t format_version;
    uint32_t abi_stamp;
    uint64_t payload_size;
    uint64_t total_size;
    char platform[32];
    char name[128];
    char version[64];
    char module[128];
    char payload_sha256[65];
    char container_sha256[65];
    int32_t export_count;
} pymz_mzx_info;

/* ELF header summary (no interpretation beyond structure). */
typedef struct {
    int32_t abi_version;
    int32_t is_64;
    int32_t little_endian;
    uint16_t elf_type;
    uint16_t machine;
} pymz_elf_info;

int pymz_native_abi_version(void);
const char* pymz_native_version(void);

/* out_hex receives 64 hex chars + NUL. */
int pymz_hash_file(const char* path, char out_hex[65], char* err, size_t err_len);
int pymz_hash_bytes(const uint8_t* data, size_t len, char out_hex[65]);

/* Full MZXL verification (structure + both checksums + metadata). */
int pymz_verify_file(const char* path, pymz_mzx_info* out, char* err, size_t err_len);
int pymz_verify_bytes(const uint8_t* data, size_t len, pymz_mzx_info* out,
                      char* err, size_t err_len);

/* Pack one payload into a canonical MZXL container.
   exports: array of `export_count` NUL-terminated names with matching
   arities. Returns PYMZ_OK and writes out_path on success. */
int pymz_pack_file(const char* payload_path, const char* out_path,
                   const char* name, const char* version, const char* module,
                   const char* platform, uint32_t abi_stamp,
                   const char* const* export_names, const int32_t* arities,
                   size_t export_count, char* err, size_t err_len);

/* Validate ELF structure; when `arch` is "aarch64" or "x86-64" the
   machine must also match, and ET_DYN is required (shared object). */
int pymz_elf_check_file(const char* path, const char* arch,
                         pymz_elf_info* out, char* err, size_t err_len);

#ifdef __cplusplus
}  /* extern "C" */
#endif

#endif  /* PYMZ_NATIVE_H */
