// Catches C++ exceptions thrown by the sherpa-onnx C API (a corrupt or truncated model
// makes onnxruntime throw through the C functions). A C++ exception reaching Rust
// aborts the daemon, so every call that can throw goes through one of these. The C API
// functions are passed in as pointers; the library itself is loaded at runtime.
// This does not work in Linux release builds, so `model_check.rs` tries each model first.
#include <cstddef>
#include <cstring>
#include <exception>

namespace {
void set_error(char *err, size_t len, const char *msg) {
  if (err == nullptr || len == 0) return;
  std::strncpy(err, msg, len - 1);
  err[len - 1] = '\0';
}
}  // namespace

#define FROGG_GUARD(body, fail)                                   \
  try {                                                           \
    body;                                                         \
  } catch (const std::exception &e) {                             \
    set_error(err, len, e.what());                                \
  } catch (...) {                                                 \
    set_error(err, len, "sherpa-onnx raised a native exception"); \
  }                                                               \
  return fail;

// Clang rejects a reinterpret_cast from const void * straight to a function pointer.
template <typename Fn> static Fn frogg_fn(const void *f) {
  return reinterpret_cast<Fn>(const_cast<void *>(f));
}

extern "C" {
typedef const void *(*frogg_create_fn)(const void *);
typedef const void *(*frogg_create_vad_fn)(const void *, float);
typedef void (*frogg_decode_fn)(const void *, const void *);
typedef const void *(*frogg_generate_fn)(const void *, const char *, int, float);
typedef void (*frogg_accept_fn)(const void *, const float *, int);
typedef void (*frogg_unary_fn)(const void *);

const void *frogg_sherpa_create(const void *f, const void *config, char *err, size_t len) {
  FROGG_GUARD(return frogg_fn<frogg_create_fn>(f)(config), nullptr)
}

const void *frogg_sherpa_create_vad(const void *f, const void *config, float seconds,
                                    char *err, size_t len) {
  FROGG_GUARD(return frogg_fn<frogg_create_vad_fn>(f)(config, seconds), nullptr)
}

int frogg_sherpa_decode(const void *f, const void *recognizer, const void *stream,
                        char *err, size_t len) {
  FROGG_GUARD(frogg_fn<frogg_decode_fn>(f)(recognizer, stream); return 1, 0)
}

const void *frogg_sherpa_generate(const void *f, const void *tts, const char *text, int sid,
                                  float speed, char *err, size_t len) {
  FROGG_GUARD(return frogg_fn<frogg_generate_fn>(f)(tts, text, sid, speed), nullptr)
}

int frogg_sherpa_accept(const void *f, const void *vad, const float *samples, int n,
                        char *err, size_t len) {
  FROGG_GUARD(frogg_fn<frogg_accept_fn>(f)(vad, samples, n); return 1, 0)
}

int frogg_sherpa_unary(const void *f, const void *p, char *err, size_t len) {
  FROGG_GUARD(frogg_fn<frogg_unary_fn>(f)(p); return 1, 0)
}
}
