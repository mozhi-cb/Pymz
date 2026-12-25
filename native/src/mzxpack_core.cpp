// Core implementation for mzxpack — moved verbatim from the original
// single-translation-unit native/mzxpack.cpp (byte layouts, budgets,
// and error messages preserved exactly; parity is covered by
// native/tests/test_parity.cpp against the reference artifact).

#include "mzxpack_core.h"

#include <algorithm>
#include <cstdio>
#include <cstring>
#include <fstream>

namespace mzxpack {

// ---------------------------------------------------------------- sha256

namespace {

uint32_t rotr(uint32_t value, unsigned bits) {
    return (value >> bits) | (value << (32 - bits));
}

}  // namespace

Sha256::Sha256() {
    state = {0x6a09e667u, 0xbb67ae85u, 0x3c6ef372u, 0xa54ff53au,
             0x510e527fu, 0x9b05688cu, 0x1f83d9abu, 0x5be0cd19u};
}

void Sha256::compress(const uint8_t* chunk) {
    static const std::array<uint32_t, 64> k = {
        0x428a2f98u, 0x71374491u, 0xb5c0fbcfu, 0xe9b5dba5u, 0x3956c25bu,
        0x59f111f1u, 0x923f82a4u, 0xab1c5ed5u, 0xd807aa98u, 0x12835b01u,
        0x243185beu, 0x550c7dc3u, 0x72be5d74u, 0x80deb1feu, 0x9bdc06a7u,
        0xc19bf174u, 0xe49b69c1u, 0xefbe4786u, 0x0fc19dc6u, 0x240ca1ccu,
        0x2de92c6fu, 0x4a7484aau, 0x5cb0a9dcu, 0x76f988dau, 0x983e5152u,
        0xa831c66du, 0xb00327c8u, 0xbf597fc7u, 0xc6e00bf3u, 0xd5a79147u,
        0x06ca6351u, 0x14292967u, 0x27b70a85u, 0x2e1b2138u, 0x4d2c6dfcu,
        0x53380d13u, 0x650a7354u, 0x766a0abbu, 0x81c2c92eu, 0x92722c85u,
        0xa2bfe8a1u, 0xa81a664bu, 0xc24b8b70u, 0xc76c51a3u, 0xd192e819u,
        0xd6990624u, 0xf40e3585u, 0x106aa070u, 0x19a4c116u, 0x1e376c08u,
        0x2748774cu, 0x34b0bcb5u, 0x391c0cb3u, 0x4ed8aa4au, 0x5b9cca4fu,
        0x682e6ff3u, 0x748f82eeu, 0x78a5636fu, 0x84c87814u, 0x8cc70208u,
        0x90befffau, 0xa4506cebu, 0xbef9a3f7u, 0xc67178f2u};
    std::array<uint32_t, 64> w{};
    for (size_t i = 0; i < 16; ++i) {
        w[i] = static_cast<uint32_t>(chunk[4 * i]) << 24 |
               static_cast<uint32_t>(chunk[4 * i + 1]) << 16 |
               static_cast<uint32_t>(chunk[4 * i + 2]) << 8 |
               static_cast<uint32_t>(chunk[4 * i + 3]);
    }
    for (size_t i = 16; i < 64; ++i) {
        uint32_t s0 = rotr(w[i - 15], 7) ^ rotr(w[i - 15], 18) ^ (w[i - 15] >> 3);
        uint32_t s1 = rotr(w[i - 2], 17) ^ rotr(w[i - 2], 19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16] + s0 + w[i - 7] + s1;
    }
    uint32_t a = state[0], b = state[1], c = state[2], d = state[3];
    uint32_t e = state[4], f = state[5], g = state[6], h = state[7];
    for (size_t i = 0; i < 64; ++i) {
        uint32_t s1 = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25);
        uint32_t ch = (e & f) ^ (~e & g);
        uint32_t t1 = h + s1 + ch + k[i] + w[i];
        uint32_t s0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22);
        uint32_t maj = (a & b) ^ (a & c) ^ (b & c);
        uint32_t t2 = s0 + maj;
        h = g; g = f; f = e; e = d + t1;
        d = c; c = b; b = a; a = t1 + t2;
    }
    state[0] += a; state[1] += b; state[2] += c; state[3] += d;
    state[4] += e; state[5] += f; state[6] += g; state[7] += h;
}

void Sha256::update(const uint8_t* data, size_t length) {
    total_bytes += length;
    while (length > 0) {
        size_t take = std::min(length, size_t{64} - buffer_len);
        std::memcpy(buffer.data() + buffer_len, data, take);
        buffer_len += take;
        data += take;
        length -= take;
        if (buffer_len == 64) {
            compress(buffer.data());
            buffer_len = 0;
        }
    }
}

void Sha256::update(std::string_view text) {
    update(reinterpret_cast<const uint8_t*>(text.data()), text.size());
}

std::array<uint8_t, 32> Sha256::finish() {
    uint64_t bits = total_bytes * 8;
    uint8_t pad = 0x80;
    update(&pad, 1);
    uint8_t zero = 0;
    while (buffer_len != 56) update(&zero, 1);
    std::array<uint8_t, 8> length_be{};
    for (size_t i = 0; i < 8; ++i) {
        length_be[i] = static_cast<uint8_t>(bits >> (56 - 8 * i));
    }
    update(length_be.data(), 8);
    std::array<uint8_t, 32> digest{};
    for (size_t i = 0; i < 8; ++i) {
        digest[4 * i] = static_cast<uint8_t>(state[i] >> 24);
        digest[4 * i + 1] = static_cast<uint8_t>(state[i] >> 16);
        digest[4 * i + 2] = static_cast<uint8_t>(state[i] >> 8);
        digest[4 * i + 3] = static_cast<uint8_t>(state[i]);
    }
    return digest;
}

std::string hex(const std::array<uint8_t, 32>& digest) {
    static const char* digits = "0123456789abcdef";
    std::string out;
    out.reserve(64);
    for (uint8_t byte : digest) {
        out.push_back(digits[byte >> 4]);
        out.push_back(digits[byte & 0x0F]);
    }
    return out;
}

std::array<uint8_t, 32> sha256_bytes(const uint8_t* data, size_t length) {
    Sha256 hasher;
    hasher.update(data, length);
    return hasher.finish();
}

// ------------------------------------------------------------------ files

Blob read_file(const char* path) {
    std::ifstream stream(path, std::ios::binary);
    if (!stream) return {};
    stream.seekg(0, std::ios::end);
    std::streamoff size = stream.tellg();
    stream.seekg(0, std::ios::beg);
    Blob blob;
    blob.bytes.resize(static_cast<size_t>(size));
    if (size > 0) stream.read(reinterpret_cast<char*>(blob.bytes.data()), size);
    blob.ok = static_cast<bool>(stream) || size == 0;
    return blob;
}

bool write_file(const char* path, const std::vector<uint8_t>& bytes) {
    std::ofstream stream(path, std::ios::binary | std::ios::trunc);
    if (!stream) return false;
    if (!bytes.empty()) stream.write(reinterpret_cast<const char*>(bytes.data()),
                                     static_cast<std::streamsize>(bytes.size()));
    return static_cast<bool>(stream);
}

// ------------------------------------------------------------- container

namespace {

void put16(std::vector<uint8_t>& blob, size_t at, uint16_t value) {
    blob[at] = static_cast<uint8_t>(value);
    blob[at + 1] = static_cast<uint8_t>(value >> 8);
}
void put32(std::vector<uint8_t>& blob, size_t at, uint32_t value) {
    blob[at] = static_cast<uint8_t>(value);
    blob[at + 1] = static_cast<uint8_t>(value >> 8);
    blob[at + 2] = static_cast<uint8_t>(value >> 16);
    blob[at + 3] = static_cast<uint8_t>(value >> 24);
}
void put64(std::vector<uint8_t>& blob, size_t at, uint64_t value) {
    for (size_t i = 0; i < 8; ++i) {
        blob[at + i] = static_cast<uint8_t>(value >> (8 * i));
    }
}
uint16_t get16(const std::vector<uint8_t>& blob, size_t at) {
    return static_cast<uint16_t>(blob[at]) |
           static_cast<uint16_t>(blob[at + 1]) << 8;
}
uint32_t get32(const std::vector<uint8_t>& blob, size_t at) {
    return static_cast<uint32_t>(blob[at]) |
           static_cast<uint32_t>(blob[at + 1]) << 8 |
           static_cast<uint32_t>(blob[at + 2]) << 16 |
           static_cast<uint32_t>(blob[at + 3]) << 24;
}
uint64_t get64(const std::vector<uint8_t>& blob, size_t at) {
    uint64_t value = 0;
    for (size_t i = 0; i < 8; ++i) {
        value |= static_cast<uint64_t>(blob[at + i]) << (8 * i);
    }
    return value;
}

// Minimal JSON string escape for metadata values.
std::string json_escape(std::string_view text) {
    std::string out;
    for (char ch : text) {
        if (ch == '"' || ch == '\\') {
            out.push_back('\\');
            out.push_back(ch);
        } else if (static_cast<uint8_t>(ch) < 0x20) {
            char buf[8];
            std::snprintf(buf, sizeof buf, "\\u%04x", ch);
            out.append(buf);
        } else {
            out.push_back(ch);
        }
    }
    return out;
}

}  // namespace

bool valid_name(std::string_view name) {
    if (name.empty() || name.size() > 128) return false;
    for (char ch : name) {
        bool ok = (ch >= 'a' && ch <= 'z') || (ch >= 'A' && ch <= 'Z') ||
                  (ch >= '0' && ch <= '9') || ch == '_' || ch == '-';
        if (!ok) return false;
    }
    return true;
}

PackResult pack_container(const std::vector<uint8_t>& payload,
                          const MzxMeta& meta) {
    PackResult result;
    if (!valid_name(meta.name)) {
        result.error = "invalid container name";
        return result;
    }
    if (meta.module.empty() || meta.module.size() > 128) {
        result.error = "invalid module name";
        return result;
    }
    if (meta.platform.empty() || meta.platform.size() + 1 > kPlatformField) {
        result.error = "invalid platform id";
        return result;
    }
    if (meta.abi != 1 && meta.abi != 2) {
        result.error = "abi must be 1 or 2";
        return result;
    }
    if (payload.empty()) {
        result.error = "refusing to write an empty payload";
        return result;
    }
    if (payload.size() > kMaxPayload) {
        result.error = "payload exceeds 64 MiB";
        return result;
    }

    std::string metadata = "{\"name\":\"" + json_escape(meta.name) + "\",\"version\":\"" +
                           json_escape(meta.version) + "\",\"module\":\"" + json_escape(meta.module) +
                           "\",\"exports\":[";
    for (size_t i = 0; i < meta.exports.size(); ++i) {
        if (i) metadata.push_back(',');
        metadata += "{\"name\":\"" + json_escape(meta.exports[i].name) +
                    "\",\"arity\":" + std::to_string(meta.exports[i].arity) + "}";
    }
    metadata += "]}";
    if (metadata.size() > kMaxMetadata) {
        result.error = "metadata exceeds 64 KiB";
        return result;
    }

    size_t payload_offset = kHeader + metadata.size();
    uint64_t total = payload_offset + payload.size();

    std::vector<uint8_t> blob(kHeader);
    std::memcpy(blob.data(), "MZXL", 4);
    put16(blob, 4, 1);          // format version
    put16(blob, 6, static_cast<uint16_t>(meta.abi));
    put32(blob, 8, static_cast<uint32_t>(kHeader));
    std::array<uint8_t, kPlatformField> platform_field{};
    std::memcpy(platform_field.data(), meta.platform.data(),
                std::min(meta.platform.size(), kPlatformField));
    std::copy(platform_field.begin(), platform_field.end(), blob.begin() + 12);
    put64(blob, 36, total);
    put64(blob, 44, kHeader);
    put32(blob, 52, static_cast<uint32_t>(metadata.size()));
    put64(blob, 56, payload_offset);
    put64(blob, 64, payload.size());

    auto payload_digest = sha256_bytes(payload.data(), payload.size());
    std::copy(payload_digest.begin(), payload_digest.end(), blob.begin() + 72);

    blob.insert(blob.end(), metadata.begin(), metadata.end());
    blob.insert(blob.end(), payload.begin(), payload.end());

    Sha256 container_hasher;
    container_hasher.update(blob.data(), 104);
    container_hasher.update(blob.data() + 136, blob.size() - 136);
    auto container_digest = container_hasher.finish();
    std::copy(container_digest.begin(), container_digest.end(), blob.begin() + 104);

    result.ok = true;
    result.bytes = std::move(blob);
    return result;
}

bool parse_metadata(std::string_view json, MzxMeta& out) {
    auto find_string = [&](const char* key) -> std::string {
        std::string pattern = std::string("\"") + key + "\":\"";
        size_t at = json.find(pattern);
        if (at == std::string_view::npos) return {};
        at += pattern.size();
        std::string value;
        while (at < json.size() && json[at] != '"') {
            if (json[at] == '\\' && at + 1 < json.size()) {
                value.push_back(json[at + 1]);
                at += 2;
            } else {
                value.push_back(json[at]);
                ++at;
            }
        }
        return value;
    };
    out.name = find_string("name");
    out.version = find_string("version");
    out.module = find_string("module");
    if (out.name.empty() || out.module.empty()) return false;
    out.exports.clear();
    size_t at = json.find("\"exports\"");
    if (at == std::string_view::npos) return false;
    while (true) {
        size_t name_at = json.find("\"name\":\"", at);
        size_t arity_at = json.find("\"arity\":", at);
        if (name_at == std::string_view::npos || arity_at == std::string_view::npos) {
            break;
        }
        Export export_entry;
        export_entry.name = [&] {
            size_t start = name_at + 8;
            std::string value;
            size_t i = start;
            while (i < json.size() && json[i] != '"') {
                if (json[i] == '\\' && i + 1 < json.size()) {
                    value.push_back(json[i + 1]);
                    i += 2;
                } else {
                    value.push_back(json[i]);
                    ++i;
                }
            }
            return value;
        }();
        size_t value_start = arity_at + 8;
        size_t value_end = json.find_first_of(",}", value_start);
        if (value_end == std::string_view::npos) value_end = json.size();
        std::string arity_text(json.substr(value_start, value_end - value_start));
        export_entry.arity = std::atoi(arity_text.c_str());
        out.exports.push_back(std::move(export_entry));
        at = value_end;
        if (value_end >= json.size() || json[value_end] == '}') {
            // '}' here closes the export object; continue scanning after it.
            if (json.find("\"name\":\"", at) == std::string_view::npos) break;
        }
    }
    return true;
}

VerifyResult verify_container(const std::vector<uint8_t>& data) {
    VerifyResult result;
    if (data.size() < kHeader) {
        result.error = "truncated container";
        return result;
    }
    if (std::memcmp(data.data(), "MZXL", 4) != 0) {
        result.error = "not an MZXL container";
        return result;
    }
    uint16_t format_version = get16(data, 4);
    uint16_t abi = get16(data, 6);
    if (format_version != 1) {
        result.error = "unsupported container format version";
        return result;
    }
    if (abi != 1 && abi != 2) {
        result.error = "unsupported module ABI stamp";
        return result;
    }
    if (get32(data, 8) != kHeader) {
        result.error = "unexpected header size";
        return result;
    }
    std::string platform(reinterpret_cast<const char*>(data.data() + 12),
                         strnlen(reinterpret_cast<const char*>(data.data() + 12),
                                 kPlatformField));
    uint64_t total = get64(data, 36);
    uint64_t meta_offset = get64(data, 44);
    uint32_t meta_size = get32(data, 52);
    uint64_t payload_offset = get64(data, 56);
    uint64_t payload_size = get64(data, 64);
    if (total != data.size()) {
        result.error = "size field mismatch";
        return result;
    }
    if (meta_offset != kHeader) {
        result.error = "noncanonical metadata offset";
        return result;
    }
    if (payload_offset != kHeader + meta_size) {
        result.error = "noncanonical payload offset";
        return result;
    }
    if (payload_size != data.size() - payload_offset) {
        result.error = "payload size mismatch";
        return result;
    }
    if (meta_size > kMaxMetadata || payload_size > kMaxPayload) {
        result.error = "budget exceeded";
        return result;
    }
    for (size_t i = 136; i < kHeader; ++i) {
        if (data[i] != 0) {
            result.error = "reserved bytes are not zero";
            return result;
        }
    }

    auto payload_digest =
        sha256_bytes(data.data() + payload_offset, static_cast<size_t>(payload_size));
    if (std::memcmp(payload_digest.data(), data.data() + 72, 32) != 0) {
        result.error = "payload SHA-256 mismatch";
        return result;
    }
    Sha256 container_hasher;
    container_hasher.update(data.data(), 104);
    container_hasher.update(data.data() + 136, data.size() - 136);
    auto container_digest = container_hasher.finish();
    if (std::memcmp(container_digest.data(), data.data() + 104, 32) != 0) {
        result.error = "container SHA-256 mismatch";
        return result;
    }

    std::string_view metadata(reinterpret_cast<const char*>(data.data() + kHeader),
                              meta_size);
    if (!parse_metadata(metadata, result.meta)) {
        result.error = "metadata JSON is not parseable";
        return result;
    }
    result.meta.platform = platform;
    result.meta.abi = static_cast<int>(abi);

    result.ok = true;
    result.format_version = format_version;
    result.abi = abi;
    result.platform = platform;
    result.payload_size = payload_size;
    result.payload_sha256 = hex(payload_digest);
    result.container_sha256 = hex(container_digest);
    return result;
}

// ------------------------------------------------------------------- elf

bool machine_code(std::string_view arch, uint16_t& out) {
    if (arch == "aarch64") {
        out = 183;
        return true;
    }
    if (arch == "x86-64") {
        out = 62;
        return true;
    }
    return false;
}

ElfCheck read_elf(const std::vector<uint8_t>& data) {
    ElfCheck check;
    if (data.size() < 52 || std::memcmp(data.data(), "\x7f" "ELF", 4) != 0) {
        check.error = "not an ELF binary";
        return check;
    }
    check.is_64 = data[4] == 2;
    check.little_endian = data[5] == 1;
    if (!check.is_64) {
        check.error = "expected 64-bit ELF";
        return check;
    }
    if (!check.little_endian) {
        check.error = "expected little-endian ELF";
        return check;
    }
    check.elf_type = static_cast<uint16_t>(data[16]) |
                     static_cast<uint16_t>(data[17]) << 8;
    check.machine = static_cast<uint16_t>(data[18]) |
                    static_cast<uint16_t>(data[19]) << 8;
    check.ok = true;
    return check;
}

}  // namespace mzxpack
