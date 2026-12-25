// mzxpack — Pymz native packaging core (C++20, zero dependencies).
//
// Implements the performance-critical binary stages of the Pymz pipeline
// in native code with a stable command protocol:
//
//   mzxpack pack <payload-file> <out.mzx> name=<N> version=<V> module=<M>
//                platform=<P> [abi=1|2] [export=name:arity]...
//   mzxpack verify <file.mzx>      full container verification (no execution)
//   mzxpack hash <file>            print hex SHA-256 of the file
//   mzxpack elfcheck <file> <machine>   validate 64-bit LE ET_DYN + machine
//   mzxpack version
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
// Exit codes: 0 success, 1 verification/validation failure, 2 usage error.

#include <algorithm>
#include <array>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <string>
#include <string_view>
#include <vector>

namespace {

// ---------------------------------------------------------------- sha256

struct Sha256 {
    std::array<uint32_t, 8> state{};
    uint64_t total_bytes = 0;
    std::array<uint8_t, 64> buffer{};
    size_t buffer_len = 0;

    Sha256() {
        state = {0x6a09e667u, 0xbb67ae85u, 0x3c6ef372u, 0xa54ff53au,
                 0x510e527fu, 0x9b05688cu, 0x1f83d9abu, 0x5be0cd19u};
    }

    static uint32_t rotr(uint32_t value, unsigned bits) {
        return (value >> bits) | (value << (32 - bits));
    }

    void compress(const uint8_t* chunk) {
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

    void update(const uint8_t* data, size_t length) {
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

    void update(std::string_view text) {
        update(reinterpret_cast<const uint8_t*>(text.data()), text.size());
    }

    std::array<uint8_t, 32> finish() {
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
};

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

struct Blob {
    std::vector<uint8_t> bytes;
    bool ok = false;
};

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

constexpr size_t kHeader = 160;
constexpr size_t kPlatformField = 24;
constexpr size_t kMaxMetadata = 64 * 1024;
constexpr size_t kMaxPayload = 64ull * 1024 * 1024;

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

bool valid_name(std::string_view name) {
    if (name.empty() || name.size() > 128) return false;
    for (char ch : name) {
        bool ok = (ch >= 'a' && ch <= 'z') || (ch >= 'A' && ch <= 'Z') ||
                  (ch >= '0' && ch <= '9') || ch == '_' || ch == '-';
        if (!ok) return false;
    }
    return true;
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

struct Export {
    std::string name;
    int arity = 0;
};

int fail(const std::string& message) {
    std::fprintf(stderr, "mzxpack: %s\n", message.c_str());
    return 1;
}

int usage() {
    std::fprintf(stderr,
        "usage:\n"
        "  mzxpack pack <payload> <out.mzx> name=N version=V module=M platform=P\n"
        "               [abi=1|2] [export=name:arity]...\n"
        "  mzxpack verify <file.mzx>\n"
        "  mzxpack hash <file>\n"
        "  mzxpack elfcheck <file> <aarch64|x86-64>\n"
        "  mzxpack version\n");
    return 2;
}

std::string arg_value(std::string_view argument, std::string_view key) {
    if (argument.substr(0, key.size() + 1) == std::string(key) + "=") {
        return std::string(argument.substr(key.size() + 1));
    }
    return {};
}

int command_pack(int argc, char** argv) {
    if (argc < 6) return usage();
    const char* payload_path = argv[2];
    const char* out_path = argv[3];
    std::string name, version, module, platform;
    int abi = 1;
    std::vector<Export> exports;
    for (int i = 4; i < argc; ++i) {
        std::string_view arg = argv[i];
        if (auto value = arg_value(arg, "name"); !value.empty() || arg == "name=") {
            name = value;
        } else if (auto value = arg_value(arg, "version"); !value.empty() || arg == "version=") {
            version = value;
        } else if (auto value = arg_value(arg, "module"); !value.empty() || arg == "module=") {
            module = value;
        } else if (auto value = arg_value(arg, "platform"); !value.empty() || arg == "platform=") {
            platform = value;
        } else if (auto value = arg_value(arg, "abi"); !value.empty() || arg == "abi=") {
            if (value != "1" && value != "2") return fail("abi must be 1 or 2");
            abi = value == "1" ? 1 : 2;
        } else if (auto value = arg_value(arg, "export"); !value.empty() || arg.substr(0, 7) == "export=") {
            size_t colon = value.rfind(':');
            if (colon == std::string::npos) return fail("export=name:arity expected");
            std::string ex_name = value.substr(0, colon);
            std::string arity_text = value.substr(colon + 1);
            if (!valid_name(ex_name)) return fail("bad export name: " + ex_name);
            if (arity_text.empty()) return fail("empty arity");
            int arity = 0;
            try {
                arity = std::stoi(arity_text);
            } catch (...) {
                return fail("bad arity: " + arity_text);
            }
            if (arity < -1 || arity > 64) return fail("arity out of range");
            exports.push_back({ex_name, arity});
        } else {
            return fail("unknown pack argument: " + std::string(arg));
        }
    }
    if (!valid_name(name)) return fail("invalid container name");
    if (module.empty() || module.size() > 128) return fail("invalid module name");
    if (platform.empty() || platform.size() + 1 > kPlatformField) {
        return fail("invalid platform id");
    }

    Blob payload = read_file(payload_path);
    if (!payload.ok) return fail(std::string("cannot read payload: ") + payload_path);
    if (payload.bytes.empty()) return fail("refusing to write an empty payload");
    if (payload.bytes.size() > kMaxPayload) return fail("payload exceeds 64 MiB");

    std::string metadata = "{\"name\":\"" + json_escape(name) + "\",\"version\":\"" +
                           json_escape(version) + "\",\"module\":\"" + json_escape(module) +
                           "\",\"exports\":[";
    for (size_t i = 0; i < exports.size(); ++i) {
        if (i) metadata.push_back(',');
        metadata += "{\"name\":\"" + json_escape(exports[i].name) + "\",\"arity\":" +
                    std::to_string(exports[i].arity) + "}";
    }
    metadata += "]}";
    if (metadata.size() > kMaxMetadata) return fail("metadata exceeds 64 KiB");

    size_t payload_offset = kHeader + metadata.size();
    uint64_t total = payload_offset + payload.bytes.size();

    std::vector<uint8_t> blob(kHeader);
    std::memcpy(blob.data(), "MZXL", 4);
    put16(blob, 4, 1);          // format version
    put16(blob, 6, static_cast<uint16_t>(abi));
    put32(blob, 8, static_cast<uint32_t>(kHeader));
    std::array<uint8_t, kPlatformField> platform_field{};
    std::memcpy(platform_field.data(), platform.data(),
                std::min(platform.size(), kPlatformField));
    std::copy(platform_field.begin(), platform_field.end(), blob.begin() + 12);
    put64(blob, 36, total);
    put64(blob, 44, kHeader);
    put32(blob, 52, static_cast<uint32_t>(metadata.size()));
    put64(blob, 56, payload_offset);
    put64(blob, 64, payload.bytes.size());

    Sha256 payload_hasher;
    payload_hasher.update(payload.bytes.data(), payload.bytes.size());
    auto payload_digest = payload_hasher.finish();
    std::copy(payload_digest.begin(), payload_digest.end(), blob.begin() + 72);

    blob.insert(blob.end(), metadata.begin(), metadata.end());
    blob.insert(blob.end(), payload.bytes.begin(), payload.bytes.end());

    Sha256 container_hasher;
    container_hasher.update(blob.data(), 104);
    container_hasher.update(blob.data() + 136, blob.size() - 136);
    auto container_digest = container_hasher.finish();
    std::copy(container_digest.begin(), container_digest.end(), blob.begin() + 104);

    if (!write_file(out_path, blob)) {
        return fail(std::string("cannot write: ") + out_path);
    }
    std::printf("packed %s (%llu bytes, %zu export(s), platform %s, abi %d)\n",
                out_path, static_cast<unsigned long long>(total), exports.size(),
                platform.c_str(), abi);
    return 0;
}

int command_verify(int argc, char** argv) {
    if (argc != 3) return usage();
    Blob blob = read_file(argv[2]);
    if (!blob.ok) return fail(std::string("cannot read: ") + argv[2]);
    const auto& data = blob.bytes;
    if (data.size() < kHeader) return fail("truncated container");
    if (std::memcmp(data.data(), "MZXL", 4) != 0) return fail("not an MZXL container");
    uint16_t format_version = get16(data, 4);
    uint16_t abi = get16(data, 6);
    if (format_version != 1) return fail("unsupported container format version");
    if (abi != 1 && abi != 2) return fail("unsupported module ABI stamp");
    if (get32(data, 8) != kHeader) return fail("unexpected header size");
    std::string platform(reinterpret_cast<const char*>(data.data() + 12),
                         strnlen(reinterpret_cast<const char*>(data.data() + 12),
                                 kPlatformField));
    uint64_t total = get64(data, 36);
    uint64_t meta_offset = get64(data, 44);
    uint32_t meta_size = get32(data, 52);
    uint64_t payload_offset = get64(data, 56);
    uint64_t payload_size = get64(data, 64);
    if (total != data.size()) return fail("size field mismatch");
    if (meta_offset != kHeader) return fail("noncanonical metadata offset");
    if (payload_offset != kHeader + meta_size) return fail("noncanonical payload offset");
    if (payload_size != data.size() - payload_offset) return fail("payload size mismatch");
    if (meta_size > kMaxMetadata || payload_size > kMaxPayload) return fail("budget exceeded");
    for (size_t i = 136; i < kHeader; ++i) {
        if (data[i] != 0) return fail("reserved bytes are not zero");
    }

    Sha256 payload_hasher;
    payload_hasher.update(data.data() + payload_offset, static_cast<size_t>(payload_size));
    auto payload_digest = payload_hasher.finish();
    if (std::memcmp(payload_digest.data(), data.data() + 72, 32) != 0) {
        return fail("payload SHA-256 mismatch");
    }
    Sha256 container_hasher;
    container_hasher.update(data.data(), 104);
    container_hasher.update(data.data() + 136, data.size() - 136);
    auto container_digest = container_hasher.finish();
    if (std::memcmp(container_digest.data(), data.data() + 104, 32) != 0) {
        return fail("container SHA-256 mismatch");
    }

    std::printf("format=MZXL v%u\n", format_version);
    std::printf("abi=%u\n", abi);
    std::printf("platform=%s\n", platform.c_str());
    std::printf("payload_bytes=%llu\n",
                static_cast<unsigned long long>(payload_size));
    std::printf("payload_sha256=%s\n", hex(payload_digest).c_str());
    std::printf("verified=1\n");
    return 0;
}

int command_hash(int argc, char** argv) {
    if (argc != 3) return usage();
    Blob blob = read_file(argv[2]);
    if (!blob.ok) return fail(std::string("cannot read: ") + argv[2]);
    Sha256 hasher;
    hasher.update(blob.bytes.data(), blob.bytes.size());
    std::printf("%s\n", hex(hasher.finish()).c_str());
    return 0;
}

int command_elfcheck(int argc, char** argv) {
    if (argc != 4) return usage();
    Blob blob = read_file(argv[2]);
    if (!blob.ok) return fail(std::string("cannot read: ") + argv[2]);
    const auto& data = blob.bytes;
    if (data.size() < 52 || std::memcmp(data.data(), "\x7f" "ELF", 4) != 0) {
        return fail("not an ELF binary");
    }
    if (data[4] != 2) return fail("expected 64-bit ELF");
    if (data[5] != 1) return fail("expected little-endian ELF");
    std::string machine = argv[3];
    uint16_t want = 0;
    if (machine == "aarch64") want = 183;
    else if (machine == "x86-64") want = 62;
    else return fail("unknown machine name (use aarch64 or x86-64)");
    uint16_t elf_type = get16(data, 16);
    uint16_t elf_machine = get16(data, 18);
    if (elf_type != 3) return fail("expected ET_DYN shared object");
    if (elf_machine != want) {
        std::fprintf(stderr, "mzxpack: ELF machine %u != %u (%s)\n", elf_machine,
                     want, machine.c_str());
        return 1;
    }
    std::printf("elf_ok=1 machine=%s\n", machine.c_str());
    return 0;
}

}  // namespace

int main(int argc, char** argv) {
    if (argc < 2) return usage();
    std::string_view command = argv[1];
    if (command == "pack") return command_pack(argc, argv);
    if (command == "verify") return command_verify(argc, argv);
    if (command == "hash") return command_hash(argc, argv);
    if (command == "elfcheck") return command_elfcheck(argc, argv);
    if (command == "version") {
        std::printf("mzxpack 1.0 (C++20)\n");
        return 0;
    }
    return usage();
}
