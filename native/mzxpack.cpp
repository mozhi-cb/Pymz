// mzxpack — CLI for the Pymz native packaging core (C++20, zero deps).
//
// Thin command-line front end over native/src/mzxpack_core.cpp; the argv
// protocol and printed output are byte-stable (the Python test suite
// parses them) and unchanged from the original single-file tool:
//
//   mzxpack pack <payload-file> <out.mzx> name=<N> version=<V> module=<M>
//                platform=<P> [abi=1|2] [export=name:arity]...
//   mzxpack verify <file.mzx>      full container verification (no execution)
//   mzxpack hash <file>            print hex SHA-256 of the file
//   mzxpack elfcheck <file> <machine>   validate 64-bit LE ET_DYN + machine
//   mzxpack version
//
// Exit codes: 0 success, 1 verification/validation failure, 2 usage error.

#include <cstdio>
#include <cstring>
#include <string>
#include <string_view>
#include <vector>

#include "mzxpack_core.h"

namespace {

using mzxpack::Blob;
using mzxpack::Export;
using mzxpack::MzxMeta;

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
            if (!mzxpack::valid_name(ex_name)) return fail("bad export name: " + ex_name);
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

    Blob payload = mzxpack::read_file(payload_path);
    if (!payload.ok) return fail(std::string("cannot read payload: ") + payload_path);

    MzxMeta meta{name, version, module, platform, abi, exports};
    auto packed = mzxpack::pack_container(payload.bytes, meta);
    if (!packed.ok) return fail(packed.error);
    if (!mzxpack::write_file(out_path, packed.bytes)) {
        return fail(std::string("cannot write: ") + out_path);
    }
    std::printf("packed %s (%llu bytes, %zu export(s), platform %s, abi %d)\n",
                out_path, static_cast<unsigned long long>(packed.bytes.size()),
                exports.size(), platform.c_str(), abi);
    return 0;
}

int command_verify(int argc, char** argv) {
    if (argc != 3) return usage();
    Blob blob = mzxpack::read_file(argv[2]);
    if (!blob.ok) return fail(std::string("cannot read: ") + argv[2]);
    auto result = mzxpack::verify_container(blob.bytes);
    if (!result.ok) return fail(result.error);
    std::printf("format=MZXL v%u\n", result.format_version);
    std::printf("abi=%u\n", result.abi);
    std::printf("platform=%s\n", result.platform.c_str());
    std::printf("payload_bytes=%llu\n",
                static_cast<unsigned long long>(result.payload_size));
    std::printf("payload_sha256=%s\n", result.payload_sha256.c_str());
    std::printf("verified=1\n");
    return 0;
}

int command_hash(int argc, char** argv) {
    if (argc != 3) return usage();
    Blob blob = mzxpack::read_file(argv[2]);
    if (!blob.ok) return fail(std::string("cannot read: ") + argv[2]);
    std::printf("%s\n",
                mzxpack::hex(mzxpack::sha256_bytes(blob.bytes.data(),
                                                   blob.bytes.size())).c_str());
    return 0;
}

int command_elfcheck(int argc, char** argv) {
    if (argc != 4) return usage();
    Blob blob = mzxpack::read_file(argv[2]);
    if (!blob.ok) return fail(std::string("cannot read: ") + argv[2]);
    auto check = mzxpack::read_elf(blob.bytes);
    if (!check.ok) return fail(check.error);
    std::string machine = argv[3];
    uint16_t want = 0;
    if (!mzxpack::machine_code(machine, want)) {
        return fail("unknown machine name (use aarch64 or x86-64)");
    }
    if (check.elf_type != 3) return fail("expected ET_DYN shared object");
    if (check.machine != want) {
        std::fprintf(stderr, "mzxpack: ELF machine %u != %u (%s)\n", check.machine,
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
