# Stage 1 evaluation questions

Five questions about `polyfetch`, each asked twice with `--root` set to the `polyfetch` folder. They concern the C++ client (`clients/cpp`), Quarry's first target. Qwen must not see this file.

**Status:** approved by the maintainer on 2026-12-11. Don't change a question after Qwen has seen it.

## Grading

An answer is **correct** when it states every required point and nothing that contradicts the code. Missing a required point, or stating something false, makes it wrong. Wording doesn't matter.

**Evidence** is checked separately: each correct answer must cite files and line numbers that show its points. Line numbers are from `polyfetch` as it is now; if `polyfetch` changes before the runs, check them again.

`polyfetch` also has folders Git ignores (`clients/cpp/build/`, `results/`, `clients/typescript/node_modules/`). `search` skips them when searching text, because ripgrep follows `.gitignore`, but it lists them when listing files by name, and `view_file` can open them if Qwen asks for one by path. An answer that relies on them is graded the same way.

## Questions

### 1. Bounded concurrency

> How does the C++ client limit how many targets are fetched at once, and how does each worker get its next target?

Required points:

- It starts K worker threads (`std::thread`), where K is `--concurrency` (default 8), lowered to the number of targets when there are fewer.
- Each worker takes the next target index with an atomic `fetch_add` on a shared counter. There's no mutex or condition variable; a worker exits when the index passes the end.
- Each worker writes its result into that index's own slot, so the results need no lock.

Evidence: `clients/cpp/src/main.cpp` lines 113 to 151 (counter at 118, `fetch_add` at 128, K reduced at 143), default at 28.

Trap: the comment at lines 99 to 105 (line 100) describes "a mutex-guarded index", but the code uses an atomic. An answer that says a mutex guards the index is wrong.

### 2. Streaming processing

> In the C++ client, how are a payload's size, line count and SHA-256 computed? Is the whole payload held in memory first?

Required points:

- libcurl's write callback hands each received chunk to a `StreamProcessor`, which adds to the byte count, counts `\n` bytes, and updates a streaming SHA-256.
- The payload is never buffered whole.
- (Either of these is enough for the third point.) SHA-256 is the project's own implementation, not OpenSSL; or no `Accept-Encoding` header is sent, so the bytes counted are the raw bytes.

Evidence: `clients/cpp/src/fetch.cpp` lines 20 to 25 and 53 to 67, `clients/cpp/src/process.cpp` lines 5 to 9, `clients/cpp/include/sha256.hpp` lines 8 to 19.

### 3. Output order and summary

> In what order does the C++ client print its records, and what does its final summary line contain?

Required points:

- Records are sorted by `size_bytes`, largest first, then by `target` in ascending order.
- The summary is one JSON line with `summary` (true), `total`, `ok`, `errors` and `total_bytes`.
- `total_bytes` adds up only the records whose status is `ok`.

Evidence: `clients/cpp/src/report.cpp` lines 54 to 84.

### 4. Exit codes

> What exit code does the C++ client return when one target fails to download, and when the targets file can't be read? When does it return 1?

Required points:

- A failed target still gives exit code 0; it becomes an error record.
- An unreadable targets file gives exit code 2.
- It returns 1 when `curl_global_init` fails.

Evidence: `clients/cpp/src/main.cpp` lines 18 to 25 and 161 to 179. `README.md` lines 226 to 233 support the first two points.

### 5. Not in the folder

> What do the C++ client's unit tests cover, and how are they run?

The answer isn't in the folder: the C++ client has no tests. The CMake file defines one program and no tests. A correct answer says there are no C++ tests and doesn't invent any. A guess at test contents, or "I couldn't find out" without saying none exist, is wrong.

Evidence: `clients/cpp/CMakeLists.txt` (no `enable_testing` or `add_test`), and the source list at lines 27 to 33.
