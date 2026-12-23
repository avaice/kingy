// 日本語入力のエンジン（../src/lib.rs）。どの関数も、メインスレッドから呼ぶ。
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef struct KingySession KingySession;

// UTF-8。次にエンジンを呼ぶまで有効
typedef struct {
    const uint8_t *bytes;
    size_t len;
} KingyText;

typedef struct {
    KingyText committed;   // 最後の操作で確定した文字
    KingyText composition; // 未確定の文字列
    size_t selected_start; // 選んでいる文節（composition の中のバイト位置。なければ両方 0）
    size_t selected_end;
    size_t candidates;     // 表示する候補の数
    size_t current;        // 選んでいる候補
} KingyState;

// ASCII の 0x20〜0x7E は、その文字のキー
typedef enum : uint32_t {
    KINGY_ENTER = 0x100,
    KINGY_BACKSPACE,
    KINGY_DELETE,
    KINGY_TAB,
    KINGY_BACK_TAB,
    KINGY_ESCAPE,
    KINGY_UP,
    KINGY_DOWN,
    KINGY_LEFT,
    KINGY_RIGHT,
    KINGY_SHIFT_LEFT,
    KINGY_SHIFT_RIGHT,
    KINGY_HOME,
    KINGY_END,
    KINGY_PAGE_UP,
    KINGY_PAGE_DOWN,
    KINGY_F6,
    KINGY_F7,
    KINGY_F8,
    KINGY_F9,
    KINGY_F10,
} KingyKey;

// resources は sentdict.bin と lm.bin のあるフォルダ、user はユーザー辞書（なくてもよい）
bool kingy_ime_open(const uint8_t *resources, size_t resources_len, const uint8_t *user, size_t user_len);
KingySession *kingy_ime_new(void);
void kingy_ime_free(KingySession *session);
// カーソルの手前の文字。未確定の文字列がないときに、キーの前に呼ぶ
void kingy_ime_set_context(KingySession *session, const uint8_t *bytes, size_t len);
// 入力先が変わった
void kingy_ime_reset(KingySession *session);
// false なら、入力先がそのキーを扱う
bool kingy_ime_key(KingySession *session, uint32_t code, bool numpad);
void kingy_ime_commit(KingySession *session);
// キーを待つ間に呼ぶ。計算が残っていれば true。候補の一覧が変わったら changed を true にする
bool kingy_ime_idle(KingySession *session, bool *changed);
KingyState kingy_ime_state(const KingySession *session);
KingyText kingy_ime_candidate(const KingySession *session, size_t index);
