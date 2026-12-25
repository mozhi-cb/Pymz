// C ABI tests (run by ctest): exercise the pymz_native FFI surface the
// Rust engine uses — hash parity, verify info fields, pack + verify
// roundtrip with own values, pack determinism, error propagation, ELF
// checks. Byte-for-byte reproduction of the reference container is
// covered by tests/test_parity.cpp; this file covers the C contract.

#include <cstdio>
#include <cstring>
#include <string>

#include "pymz_native.h"

namespace {

int failures = 0;

void check(bool ok, const std::string& what) {
    if (ok) {
        std::printf("PASS %s\n", what.c_str());
    } else {
        std::printf("FAIL %s\n", what.c_str());
        ++failures;
    }
}

std::string read_all(const std::string& path) {
    FILE* f = std::fopen(path.c_str(), "rb");
    if (f == nullptr) return {};
    std::fseek(f, 0, SEEK_END);
    long size = std::ftell(f);
    std::fseek(f, 0, SEEK_SET);
    std::string bytes(static_cast<size_t>(size), '\0');
    size_t got = size > 0 ? std::fread(bytes.data(), 1, bytes.size(), f) : 0;
    std::fclose(f);
    return got == bytes.size() ? bytes : std::string();
}

}  // namespace

int main(int argc, char** argv) {
    if (argc != 3) {
        std::fprintf(stderr, "usage: test_ffi <repo-root> <tmp-dir>\n");
        return 2;
    }
    std::string root = argv[1];
    std::string tmp = argv[2];
    const std::string fixture = root + "/tests/fixtures/mzx/Input.mzx";

    char err[512] = {0};

    check(pymz_native_abi_version() == PYMZ_NATIVE_ABI_VERSION, "abi version match");
    check(std::strlen(pymz_native_version()) > 0, "version string");

    // hash parity with the known value of the reference container
    char hex[65] = {0};
    int rc = pymz_hash_file(fixture.c_str(), hex, err, sizeof err);
    check(rc == PYMZ_OK && std::strcmp(hex,
          "76e25e5f3ded6c9ccbc47b83bf9e2366d9f2fa45931e2261a3931f0942c7a3fc") == 0,
          "pymz_hash_file reference value");
    rc = pymz_hash_file((root + "/no-such-file").c_str(), hex, err, sizeof err);
    check(rc == PYMZ_IO_ERROR && err[0] != '\0', "hash missing file -> IO error + message");

    // hash_bytes over the first bytes of the fixture
    std::string fixture_bytes = read_all(fixture);
    rc = pymz_hash_bytes(reinterpret_cast<const uint8_t*>(fixture_bytes.data()),
                         fixture_bytes.size(), hex);
    check(rc == PYMZ_OK && std::strcmp(hex,
          "76e25e5f3ded6c9ccbc47b83bf9e2366d9f2fa45931e2261a3931f0942c7a3fc") == 0,
          "pymz_hash_bytes matches pymz_hash_file");

    // verify: info fields of the reference container
    pymz_mzx_info info;
    std::memset(&info, 0, sizeof info);
    rc = pymz_verify_file(fixture.c_str(), &info, err, sizeof err);
    check(rc == PYMZ_OK && info.verified == 1, "verify reference container");
    check(std::strcmp(info.platform, "linux-x86_64") == 0 &&
              info.abi_stamp == 2 && info.format_version == 1,
          "verify info platform/abi/format");
    check(std::strcmp(info.name, "Input") == 0 &&
              std::strcmp(info.module, "input") == 0 &&
              info.export_count == 14,
          "verify info metadata fields");
    check(info.payload_size == 35336 && info.total_size == 35965 &&
              std::strlen(info.payload_sha256) == 64,
          "verify info sizes and hash");
    rc = pymz_verify_file((root + "/no-such.mzx").c_str(), &info, err, sizeof err);
    check(rc == PYMZ_IO_ERROR, "verify missing file -> IO error");

    // tampered container -> PYMZ_FAIL with message
    {
        std::string tampered = fixture_bytes;
        tampered.back() ^= 0xFF;
        std::string path = tmp + "/tampered.mzx";
        FILE* f = std::fopen(path.c_str(), "wb");
        std::fwrite(tampered.data(), 1, tampered.size(), f);
        std::fclose(f);
        err[0] = '\0';
        rc = pymz_verify_file(path.c_str(), &info, err, sizeof err);
        check(rc == PYMZ_FAIL && err[0] != '\0', "tampered container -> fail + message");
    }

    // pack with own values; payload extracted from the reference container
    // (payload offset = 160 + meta_size, meta_size = u32 LE at offset 52)
    uint32_t meta_size = 0;
    for (int i = 0; i < 4; ++i) {
        meta_size |= static_cast<uint32_t>(
            static_cast<uint8_t>(fixture_bytes[52 + i])) << (8 * i);
    }
    std::string payload = fixture_bytes.substr(160 + meta_size);
    std::string payload_path = tmp + "/payload.bin";
    {
        FILE* f = std::fopen(payload_path.c_str(), "wb");
        std::fwrite(payload.data(), 1, payload.size(), f);
        std::fclose(f);
    }
    const char* exports[2] = {"alpha", "beta"};
    int32_t arities[2] = {1, 2};
    const std::string packed_a = tmp + "/ffi-a.mzx";
    const std::string packed_b = tmp + "/ffi-b.mzx";
    err[0] = '\0';
    rc = pymz_pack_file(payload_path.c_str(), packed_a.c_str(), "ffitest", "2.0",
                        "ffi_mod", "linux-x86_64", 1, exports, arities, 2,
                        err, sizeof err);
    check(rc == PYMZ_OK, "pymz_pack_file");
    rc = pymz_pack_file(payload_path.c_str(), packed_b.c_str(), "ffitest", "2.0",
                        "ffi_mod", "linux-x86_64", 1, exports, arities, 2,
                        err, sizeof err);
    check(rc == PYMZ_OK && read_all(packed_a) == read_all(packed_b),
          "pack is deterministic (two runs byte-identical)");

    // verify the pack through verify_bytes with the same ABI version
    std::string packed_bytes = read_all(packed_a);
    pymz_mzx_info roundtrip;
    std::memset(&roundtrip, 0, sizeof roundtrip);
    rc = pymz_verify_bytes(reinterpret_cast<const uint8_t*>(packed_bytes.data()),
                           packed_bytes.size(), &roundtrip, err, sizeof err);
    check(rc == PYMZ_OK && roundtrip.verified == 1 &&
              std::strcmp(roundtrip.name, "ffitest") == 0 &&
              std::strcmp(roundtrip.version, "2.0") == 0 &&
              std::strcmp(roundtrip.module, "ffi_mod") == 0 &&
              roundtrip.export_count == 2 && roundtrip.abi_stamp == 1 &&
              roundtrip.payload_size == payload.size(),
          "verify_bytes roundtrip of own pack");

    // invalid pack inputs fail closed
    rc = pymz_pack_file(payload_path.c_str(), (tmp + "/bad.mzx").c_str(),
                        "not a valid name!", "1", "m", "linux-x86_64", 1, nullptr,
                        nullptr, 0, err, sizeof err);
    check(rc == PYMZ_FAIL && err[0] != '\0', "invalid name -> fail + message");
    rc = pymz_pack_file((root + "/no-such-payload").c_str(),
                        (tmp + "/bad.mzx").c_str(), "x", "1", "m",
                        "linux-x86_64", 1, nullptr, nullptr, 0, err, sizeof err);
    check(rc == PYMZ_IO_ERROR, "missing payload -> IO error");

    // ELF checks
    pymz_elf_info elf_info;
    rc = pymz_elf_check_file((root + "/tests/fixtures/elf/libaarch64.so").c_str(),
                             "aarch64", &elf_info, err, sizeof err);
    check(rc == PYMZ_OK && elf_info.machine == 183, "elf_check aarch64 fixture");
    rc = pymz_elf_check_file((root + "/tests/fixtures/elf/libx86_64.so").c_str(),
                             "aarch64", &elf_info, err, sizeof err);
    check(rc == PYMZ_FAIL && err[0] != '\0', "elf_check wrong machine -> fail + message");
    rc = pymz_elf_check_file((root + "/tests/fixtures/elf/libaarch64.so").c_str(),
                             "sparc", &elf_info, err, sizeof err);
    check(rc == PYMZ_FAIL, "elf_check unknown arch name -> fail");

    if (failures != 0) {
        std::printf("%d failure(s)\n", failures);
        return 1;
    }
    std::printf("all FFI tests passed\n");
    return 0;
}
