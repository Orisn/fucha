// Disposable hosted Windows test helper. Never linked into Fucha or its installer.
#define WIN32_LEAN_AND_MEAN
#define _WIN32_WINNT 0x0A00
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <initguid.h>
#include <fwpmu.h>
#include <objbase.h>
#include <array>
#include <cwchar>
#include <cstdio>
#include <cstring>
#include <stdexcept>
#include <string>

#pragma comment(lib, "Fwpuclnt.lib")
#pragma comment(lib, "Ws2_32.lib")
#pragma comment(lib, "Ole32.lib")

namespace {
constexpr auto NAME = L"Fucha disposable owned fixture deny fence";
constexpr UINT32 V4 = 0x7f000001u;

void require(bool ok, const char* msg) {
    if (!ok) throw std::runtime_error(msg);
}
void check(DWORD rc, const char* fn) {
    if (rc != ERROR_SUCCESS) {
        std::fprintf(stderr, "%s: 0x%08lx\n", fn, static_cast<unsigned long>(rc));
        throw std::runtime_error("WFP operation failed; fixture must not start");
    }
}
bool same(const GUID& a, const GUID& b) { return !!IsEqualGUID(a, b); }
void assert_runner() {
    wchar_t gh[16]{}, re[32]{};
    GetEnvironmentVariableW(L"GITHUB_ACTIONS", gh, 16);
    GetEnvironmentVariableW(L"RUNNER_ENVIRONMENT", re, 32);
    require(wcscmp(gh, L"true") == 0 && wcscmp(re, L"github-hosted") == 0,
            "requires disposable GitHub-hosted Windows");
}
GUID filter_key(GUID base, unsigned index) {
    base.Data1 ^= static_cast<unsigned long>(index + 1u);
    return base;
}
UINT16 port_of(const wchar_t* text) {
    auto n = wcslen(text);
    require(n > 0 && n <= 5 && wcsspn(text, L"0123456789") == n, "invalid port");
    unsigned long p = wcstoul(text, nullptr, 10);
    require(p >= 1024 && p <= 65535, "invalid fixture port");
    return static_cast<UINT16>(p);
}

struct Engine {
    HANDLE value{};
    Engine() { check(FwpmEngineOpen0(nullptr, RPC_C_AUTHN_WINNT, nullptr, nullptr, &value), "FwpmEngineOpen0"); }
    ~Engine() { if (value) FwpmEngineClose0(value); }
    Engine(const Engine&) = delete;
    Engine& operator=(const Engine&) = delete;
};
template<class T> struct OwnedFwpm {
    T* ptr{};
    ~OwnedFwpm() {
        if (ptr) {
            void* raw = ptr;
            FwpmFreeMemory0(&raw);
        }
    }
};
struct Txn {
    HANDLE engine;
    bool done = false;
    explicit Txn(HANDLE e): engine(e) { check(FwpmTransactionBegin0(e, 0), "FwpmTransactionBegin0"); }
    ~Txn() { if (!done) FwpmTransactionAbort0(engine); }
    void commit() { check(FwpmTransactionCommit0(engine), "FwpmTransactionCommit0"); done = true; }
};

struct Spec {
    const GUID* layer;
    const GUID* field;
    FWP_MATCH_TYPE comparison;
    FWP_DATA_TYPE type;
    UINT32 datum;
};
constexpr unsigned RULES = 8;
std::array<Spec, RULES> specs(UINT16 port) {
    return {{
        {&FWPM_LAYER_ALE_AUTH_CONNECT_V4, &FWPM_CONDITION_IP_REMOTE_ADDRESS, FWP_MATCH_NOT_EQUAL, FWP_UINT32, V4},
        {&FWPM_LAYER_ALE_AUTH_CONNECT_V4, &FWPM_CONDITION_IP_REMOTE_PORT, FWP_MATCH_NOT_EQUAL, FWP_UINT16, port},
        {&FWPM_LAYER_ALE_AUTH_CONNECT_V4, &FWPM_CONDITION_IP_PROTOCOL, FWP_MATCH_NOT_EQUAL, FWP_UINT8, IPPROTO_TCP},
        {&FWPM_LAYER_ALE_AUTH_CONNECT_V6, nullptr, FWP_MATCH_EQUAL, FWP_EMPTY, 0},
        {&FWPM_LAYER_ALE_AUTH_LISTEN_V4, nullptr, FWP_MATCH_EQUAL, FWP_EMPTY, 0},
        {&FWPM_LAYER_ALE_AUTH_LISTEN_V6, nullptr, FWP_MATCH_EQUAL, FWP_EMPTY, 0},
        {&FWPM_LAYER_ALE_RESOURCE_ASSIGNMENT_V4, &FWPM_CONDITION_FLAGS, FWP_MATCH_FLAGS_ANY_SET, FWP_UINT32, FWP_CONDITION_FLAG_IS_RAW_ENDPOINT},
        {&FWPM_LAYER_ALE_RESOURCE_ASSIGNMENT_V6, &FWPM_CONDITION_FLAGS, FWP_MATCH_FLAGS_ANY_SET, FWP_UINT32, FWP_CONDITION_FLAG_IS_RAW_ENDPOINT},
    }};
}
constexpr UINT32 FLAGS = FWPM_FILTER_FLAG_PERSISTENT | FWPM_FILTER_FLAG_CLEAR_ACTION_RIGHT;
constexpr UINT16 SUBLAYER_WEIGHT = 0xfff0u;

void fill(FWPM_FILTER_CONDITION0 (&terms)[2], FWP_BYTE_BLOB* app, const Spec& spec) {
    terms[0].fieldKey = FWPM_CONDITION_ALE_APP_ID;
    terms[0].matchType = FWP_MATCH_EQUAL;
    terms[0].conditionValue.type = FWP_BYTE_BLOB_TYPE;
    terms[0].conditionValue.byteBlob = app;
    if (spec.field) {
        terms[1].fieldKey = *spec.field;
        terms[1].matchType = spec.comparison;
        auto& v = terms[1].conditionValue;
        v.type = spec.type;
        if (v.type == FWP_UINT8) v.uint8 = static_cast<UINT8>(spec.datum);
        if (v.type == FWP_UINT16) v.uint16 = static_cast<UINT16>(spec.datum);
        if (v.type == FWP_UINT32) v.uint32 = spec.datum;
    }
}
bool term_is(const FWPM_FILTER_CONDITION0& a, const FWPM_FILTER_CONDITION0& b) {
    if (!same(a.fieldKey, b.fieldKey) || a.matchType != b.matchType ||
        a.conditionValue.type != b.conditionValue.type) return false;
    const auto& x = a.conditionValue;
    const auto& y = b.conditionValue;
    switch (x.type) {
    case FWP_BYTE_BLOB_TYPE:
        return x.byteBlob && y.byteBlob && x.byteBlob->size > 0 &&
            x.byteBlob->size == y.byteBlob->size &&
            std::memcmp(x.byteBlob->data, y.byteBlob->data, x.byteBlob->size) == 0;
    case FWP_UINT8: return x.uint8 == y.uint8;
    case FWP_UINT16: return x.uint16 == y.uint16;
    case FWP_UINT32: return x.uint32 == y.uint32;
    default: return false;
    }
}
void verify(HANDLE e, const GUID& base, FWP_BYTE_BLOB* app, UINT16 port) {
    OwnedFwpm<FWPM_SUBLAYER0> sl;
    check(FwpmSubLayerGetByKey0(e, &base, &sl.ptr), "FwpmSubLayerGetByKey0");
    require(sl.ptr && sl.ptr->flags == FWPM_SUBLAYER_FLAG_PERSISTENT &&
            sl.ptr->weight == SUBLAYER_WEIGHT && !sl.ptr->providerKey &&
            sl.ptr->displayData.name && wcscmp(sl.ptr->displayData.name, NAME) == 0,
            "unexpected effective sublayer");
    auto bundle = specs(port);
    for (unsigned i = 0; i < bundle.size(); ++i) {
        const auto& spec = bundle[i];
        const auto key = filter_key(base, i);
        OwnedFwpm<FWPM_FILTER0> got;
        check(FwpmFilterGetByKey0(e, &key, &got.ptr), "FwpmFilterGetByKey0");
        FWPM_FILTER_CONDITION0 expected[2]{};
        fill(expected, app, spec);
        const auto* f = got.ptr;
        const UINT32 n = spec.field ? 2u : 1u;
        require(f && f->filterId != 0 && f->flags == FLAGS &&
                f->action.type == FWP_ACTION_BLOCK && !f->providerKey &&
                same(f->subLayerKey, base) && same(f->layerKey, *spec.layer) &&
                f->numFilterConditions == n && f->filterCondition &&
                f->displayData.name && wcscmp(f->displayData.name, NAME) == 0,
                "unexpected effective BFE rule");
        for (UINT32 term = 0; term < n; ++term) {
            unsigned found = 0;
            for (UINT32 j = 0; j < n; ++j) if (term_is(f->filterCondition[j], expected[term])) ++found;
            require(found == 1u, "WFP changed or omitted an exact rule condition");
        }
    }
}
void install(HANDLE e, const GUID& base, FWP_BYTE_BLOB* app, UINT16 port) {
    Txn txn(e);
    FWPM_SUBLAYER0 sl{};
    sl.subLayerKey = base;
    sl.displayData.name = const_cast<wchar_t*>(NAME);
    sl.flags = FWPM_SUBLAYER_FLAG_PERSISTENT;
    sl.weight = SUBLAYER_WEIGHT;
    check(FwpmSubLayerAdd0(e, &sl, nullptr), "FwpmSubLayerAdd0");
    auto bundle = specs(port);
    for (unsigned i = 0; i < bundle.size(); ++i) {
        const auto& spec = bundle[i];
        FWPM_FILTER_CONDITION0 terms[2]{};
        fill(terms, app, spec);
        FWPM_FILTER0 f{};
        f.filterKey = filter_key(base, i);
        f.displayData.name = const_cast<wchar_t*>(NAME);
        f.flags = FLAGS;
        f.layerKey = *spec.layer;
        f.subLayerKey = base;
        f.weight.type = FWP_EMPTY;
        f.action.type = FWP_ACTION_BLOCK;
        f.numFilterConditions = spec.field ? 2u : 1u;
        f.filterCondition = terms;
        check(FwpmFilterAdd0(e, &f, nullptr, nullptr), "FwpmFilterAdd0");
    }
    txn.commit();
}
void remove(HANDLE e, const GUID& base, FWP_BYTE_BLOB* app, UINT16 port) {
    Txn txn(e);
    verify(e, base, app, port);
    for (unsigned i = 0; i < RULES; ++i) {
        const auto key = filter_key(base, i);
        check(FwpmFilterDeleteByKey0(e, &key), "FwpmFilterDeleteByKey0");
    }
    check(FwpmSubLayerDeleteByKey0(e, &base), "FwpmSubLayerDeleteByKey0");
    txn.commit();
    OwnedFwpm<FWPM_SUBLAYER0> sl;
    require(FwpmSubLayerGetByKey0(e, &base, &sl.ptr) == static_cast<DWORD>(FWP_E_SUBLAYER_NOT_FOUND),
            "own sublayer removal not established");
}
// These probes never accept an external address or send HTTP. Exact WSAEACCES is
// required for negative evidence, not generic failure/timeout/connection-refused.
int probe(const wchar_t* selector, UINT16 port) {
    const bool six = wcscmp(selector, L"v6") == 0;
    const bool other = wcscmp(selector, L"other-v4") == 0;
    const bool listen_probe = wcscmp(selector, L"listen") == 0;
    require(six || other || listen_probe || wcscmp(selector, L"v4") == 0, "not an allowed probe");
    WSADATA wsa{};
    require(WSAStartup(MAKEWORD(2, 2), &wsa) == 0, "Winsock initialization failed");
    SOCKET s = socket(six ? AF_INET6 : AF_INET, SOCK_STREAM, IPPROTO_TCP);
    require(s != INVALID_SOCKET, "cannot create probe socket");
    sockaddr_in v4{};
    v4.sin_family = AF_INET;
    v4.sin_port = htons(port);
    v4.sin_addr.s_addr = htonl(other ? V4 + 1u : V4);
    int rc = SOCKET_ERROR;
    if (six) {
        sockaddr_in6 v6{};
        v6.sin6_family = AF_INET6;
        v6.sin6_port = htons(port);
        v6.sin6_addr.s6_addr[15] = 1;
        rc = connect(s, reinterpret_cast<sockaddr*>(&v6), static_cast<int>(sizeof(v6)));
    } else if (listen_probe) {
        v4.sin_port = 0;
        require(bind(s, reinterpret_cast<sockaddr*>(&v4), static_cast<int>(sizeof(v4))) == 0, "probe bind failed");
        rc = listen(s, 1);
    } else {
        rc = connect(s, reinterpret_cast<sockaddr*>(&v4), static_cast<int>(sizeof(v4)));
    }
    int err = rc == 0 ? 0 : WSAGetLastError();
    closesocket(s);
    WSACleanup();
    std::printf("winsock=%d\n", err);
    return 0;
}
void validate_target(const wchar_t* path) {
    wchar_t temp[1024]{};
    auto n = GetEnvironmentVariableW(L"RUNNER_TEMP", temp, 1024);
    require(n > 0 && n < 1024 && temp[n - 1] != L'\\', "invalid runner temp");
    std::wstring prefix(temp);
    prefix += L"\\fucha-";
    require(_wcsnicmp(path, prefix.c_str(), prefix.size()) == 0 &&
            wcsstr(path, L"..") == nullptr && wcschr(path + 2, L':') == nullptr,
            "target outside fresh Fucha runner scratch directory");
    const auto* name = wcsrchr(path, L'\\');
    require(name && (_wcsicmp(name, L"\\fucha-wfp-probe.exe") == 0 ||
            _wcsicmp(name, L"\\fucha-gpui.exe") == 0 || _wcsicmp(name, L"\\fucha-owned-runtime.exe") == 0),
            "unexpected program identity");
    auto attr = GetFileAttributesW(path);
    require(attr != INVALID_FILE_ATTRIBUTES && !(attr & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)),
            "policy program must be a normal file");
}
} // namespace

int wmain(int argc, wchar_t** argv) {
    try {
        assert_runner();
        if (argc == 4 && wcscmp(argv[1], L"probe") == 0) return probe(argv[2], port_of(argv[3]));
        require(argc == 5, "need install/check/remove, exact path, unique policy GUID and fixture port");
        const auto* verb = argv[1];
        validate_target(argv[2]);
        GUID key{};
        require(wcslen(argv[3]) == 38 && CLSIDFromString(argv[3], &key) == S_OK &&
                !same(key, GUID{}), "invalid unique policy GUID");
        const auto port = port_of(argv[4]);
        Engine engine;
        OwnedFwpm<FWP_BYTE_BLOB> app;
        check(FwpmGetAppIdFromFileName0(argv[2], &app.ptr), "FwpmGetAppIdFromFileName0");
        require(app.ptr && app.ptr->size > 0, "missing normalized application ID");
        if (wcscmp(verb, L"install") == 0) install(engine.value, key, app.ptr, port);
        else if (wcscmp(verb, L"check") == 0) verify(engine.value, key, app.ptr, port);
        else if (wcscmp(verb, L"remove") == 0) remove(engine.value, key, app.ptr, port);
        else throw std::runtime_error("unknown WFP test helper verb");
        return 0;
    } catch (const std::exception& e) {
        std::fprintf(stderr, "%s\n", e.what());
        return 1;
    }
}
