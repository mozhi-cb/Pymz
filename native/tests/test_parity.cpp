// Core parity tests (run by ctest, no framework): the mzxpack core must
// reproduce the reference Mozhi Input.mzx byte-for-byte, match SHA-256
// reference vectors, detect tampering, and validate real ELF fixtures.
//
// Usage: test_parity <repo-root>
// (repo root holds tests/fixtures/mzx/Input.mzx and tests/fixtures/elf/.)

#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

#include "mzxpack_core.h"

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

std::string hex_of(const std::vector<uint8_t>& bytes) {
    return mzxpack::hex(mzxpack::sha256_bytes(bytes.data(), bytes.size()));
}

}  // namespace

int main(int argc, char** argv) {
    if (argc != 2) {
        std::fprintf(stderr, "usage: test_parity <repo-root>\n");
        return 2;
    }
    std::string root = argv[1];
    std::string fixture = root + "/tests/fixtures/mzx/Input.mzx";
    std::string aarch64_elf = root + "/tests/fixtures/elf/libaarch64.so";
    std::string x86_elf = root + "/tests/fixtures/elf/libx86_64.so";

    // --- SHA-256 reference vectors (FIPS 180-2) ---
    {
        const char* abc = "abc";
        auto digest = mzxpack::sha256_bytes(
            reinterpret_cast<const uint8_t*>(abc), 3);
        check(mzxpack::hex(digest) ==
                  "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
              "sha256('abc') reference vector");
    }
    {
        std::vector<uint8_t> million(1'000'000, 'a');
        check(hex_of(million) ==
                  "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0",
              "sha256(1e6 x 'a') reference vector");
    }

    // --- reference container: verify + pack parity ---
    mzxpack::Blob blob = mzxpack::read_file(fixture.c_str());
    check(blob.ok, "read reference Input.mzx");
    if (!blob.ok) return 1;

    mzxpack::VerifyResult verified = mzxpack::verify_container(blob.bytes);
    check(verified.ok, "reference container verifies");
    check(verified.payload_size == 35336, "reference payload size");
    check(verified.platform == "linux-x86_64", "reference platform");
    check(verified.abi == 2, "reference ABI stamp");
    check(verified.meta.name == "Input" && verified.meta.module == "input",
          "reference metadata name/module");
    check(verified.meta.exports.size() == 14, "reference export count");

    std::vector<uint8_t> payload(blob.bytes.begin() + 160 +
                                     verified.meta.platform.size() * 0 + 0,
                                 blob.bytes.end());
    // payload offset = header + metadata size
    {
        uint64_t meta_size = 0;
        for (size_t i = 0; i < 8; ++i) {
            meta_size |= static_cast<uint64_t>(blob.bytes[52 + i]) << (8 * i);
        }
        // meta_size is u32 at offset 52 (little endian)
        meta_size = 0;
        for (size_t i = 0; i < 4; ++i) {
            meta_size |= static_cast<uint64_t>(blob.bytes[52 + i]) << (8 * i);
        }
        payload.assign(blob.bytes.begin() + static_cast<long>(160 + meta_size),
                       blob.bytes.end());
    }
    check(payload.size() == verified.payload_size, "extracted payload size");

    mzxpack::MzxMeta meta = verified.meta;
    meta.abi = static_cast<int>(verified.abi);
    mzxpack::PackResult packed = mzxpack::pack_container(payload, meta);
    check(packed.ok, "pack from parsed reference metadata");
    check(packed.ok && packed.bytes == blob.bytes,
          "pack reproduces Input.mzx byte-for-byte");

    // --- tamper detection ---
    {
        std::vector<uint8_t> tampered = blob.bytes;
        tampered.back() ^= 0xFF;
        check(!mzxpack::verify_container(tampered).ok, "tampered payload rejected");
        tampered = blob.bytes;
        tampered[140] = 1;  // reserved byte
        check(!mzxpack::verify_container(tampered).ok, "reserved-byte tamper rejected");
        check(!mzxpack::verify_container({0, 1, 2, 3}).ok, "truncated container rejected");
    }

    // --- ELF checks ---
    {
        mzxpack::Blob elf = mzxpack::read_file(aarch64_elf.c_str());
        mzxpack::ElfCheck info = mzxpack::read_elf(elf.bytes);
        check(info.ok && info.machine == 183 && info.elf_type == 3,
              "aarch64 fixture: 64-bit LE ET_DYN, machine 183");
        uint16_t code = 0;
        check(mzxpack::machine_code("aarch64", code) && code == 183 &&
                  mzxpack::machine_code("x86-64", code) && code == 62,
              "machine_code mapping");
        mzxpack::Blob wrong = mzxpack::read_file(x86_elf.c_str());
        mzxpack::ElfCheck wrong_info = mzxpack::read_elf(wrong.bytes);
        check(wrong_info.machine == 62, "x86_64 fixture machine");
    }

    if (failures != 0) {
        std::printf("%d failure(s)\n", failures);
        return 1;
    }
    std::printf("all parity tests passed\n");
    return 0;
}
