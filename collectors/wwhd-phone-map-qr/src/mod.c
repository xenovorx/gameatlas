/*
 * wwhd-phone-map v0.3.0 ("Phone Map QR"): shows a QR code for the phone map in the Start menu, and writes a live
 * snapshot for it.
 *
 * The map server runs on the computer that plays the game: GameAtlas (port 8791, a `wwhd` game in its config.toml; before it,
 * wwhd-phone-map's server.py on 8790). At start it writes this mod's Data folder: qr-<hash>.png (the QR code of its
 * address) and url.txt ("<png name>\n<url>\n"). This mod reads url.txt every few seconds, loads the PNG as a HUD
 * image and draws it in the bottom-right corner while the Start menu is open. Nothing else in the game changes.
 * No server, no QR. v0.3.0 changes nothing in the code: only who writes url.txt (GameAtlas, so the QR opens 8791).
 *
 * Start-menu detection: same as wwhd-oot-controls (sIngameUi's current state is l_ingameMenuState).
 *
 * Live snapshot (v0.2.0): about once a second it writes Data/wwhd-phone-map/live.bin, so the phone map follows the
 * game without saving (Wind Waker has no autosave). Big-endian, 1904 bytes:
 *   0 "WWPM", 4 u32 version 1, 8 u32 sequence, 12 u8 save slot, 13 u8 Link seen this second, 14 s8 room, 15 pad,
 *   16 char stage[8], 24 f32 x, y, z, 36 s16 yaw, 38 pad,
 *   40 dSv_save_c bytes 0..0x724 (live: save_info + 0x20; player map +0xC4, memory[16] +0x380, ocean +0x5C0),
 *   1868 the current stage's live dSv_memBit_c (save_info + 0x798, 0x24 bytes).
 * Offsets: hd-minimap (SAVE_PLAYER_MAP 0xE4, SAVE_MEMBIT 0x798, SAVE_INFO 0x20) and the SDK's wwhd/save.h.
 */
#include "wwhd_guest.h"
#include "wwhd/functions.h"
#include "wwhd/data.h"
#include "wwhd/actor.h"

#define WWHD_ADDR_sIngameUi          0x101F8344
#define WWHD_ADDR_l_ingameMenuState  0x1049ECB0

#define QR_SIZE     112.0f
#define QR_MARGIN   14.0f
#define CAPTION_H   16.0f

#define LIVE_SIZE    1904u
#define SAVE_DATA    0x20u
#define SAVE_DATA_N  0x724u
#define SAVE_MEMBIT  0x798u
#define SAVE_SLOT    0x12B0u

static wwhd_hud_element hud_el;
static u8 live[LIVE_SIZE];
static u32 live_seq;
static unsigned long long last_live_step;
static unsigned long long last_link_step;
static f32 link_x, link_y, link_z;
static s16 link_yaw;
static s8 link_room;
static char url_buf[256];
static char png_name[64];
static char caption[] = "Phone map";
static u32 qr_tex;
static int qr_failed;
static int hud_registered;
static int opt_show = 1;
static unsigned long long opt_rev;
static unsigned long long last_read_step;
static unsigned long long cached_epoch;

static int valid_ptr(u32 p) {
    return p >= 0x10000u && p <= 0xEFFFFFFFu && (p & 3u) == 0u;
}

static int in_start_menu(void) {
    u32 scene = WWHD_GAME_DATA(WWHD_ADDR_sIngameUi, u32);
    if (!valid_ptr(scene)) return 0;
    u32 cur = *(const volatile u32*)(scene + 0x18u);
    u32 desc = valid_ptr(cur) ? *(const volatile u32*)(cur + 0x08u) : *(const volatile u32*)(scene + 0x14u);
    return desc == (u32)&WWHD_GAME_DATA(WWHD_ADDR_l_ingameMenuState, u8);
}

static int str_eq(const char* a, const char* b) {
    for (int i = 0;; i++) {
        if (a[i] != b[i]) return 0;
        if (a[i] == '\0') return 1;
    }
}

/* Read url.txt; when the PNG name changed (new address), load the new image. */
static void refresh_qr(void) {
    s32 n = wwhd_file_read("url.txt", url_buf, sizeof(url_buf) - 1u);
    if (n <= 0) return;
    url_buf[n] = '\0';
    char name[64];
    int i = 0;
    while (i < 63 && url_buf[i] != '\0' && url_buf[i] != '\n' && url_buf[i] != '\r') {
        name[i] = url_buf[i];
        i++;
    }
    name[i] = '\0';
    if (i == 0 || (str_eq(name, png_name) && (qr_tex != 0u || qr_failed))) return;
    if (qr_tex != 0u) wwhd_hud_release(qr_tex);
    for (int k = 0; k <= i; k++) png_name[k] = name[k];
    qr_tex = wwhd_hud_texture(WWHD_HUD_DATA, png_name);
    qr_failed = qr_tex == 0u;
    wwhd_log_int("wwhd-phone-map: QR image loaded =", qr_tex != 0u);
}

static void put32(u32 at, u32 v) {
    live[at] = (u8)(v >> 24); live[at + 1] = (u8)(v >> 16); live[at + 2] = (u8)(v >> 8); live[at + 3] = (u8)v;
}

static u32 f32_bits(f32 f) {
    union { f32 f; u32 u; } c;
    c.f = f;
    return c.u;
}

/* Copy what the phone map needs out of the running game into live.bin. */
static void write_live(unsigned long long step) {
    u32 save = WWHD_GAME_DATA(WWHD_ADDR_dComIfG_save_info_pointer, u32);
    u8* play = wwhd_play_get();
    if (!valid_ptr(save) || !valid_ptr((u32)play)) return;
    live[0] = 'W'; live[1] = 'W'; live[2] = 'P'; live[3] = 'M';
    put32(4, 1u);
    put32(8, ++live_seq);
    live[12] = *(const volatile u8*)(save + SAVE_SLOT);
    live[13] = (step - last_link_step) < 60u ? 1u : 0u;
    live[14] = (u8)link_room;
    live[15] = 0;
    for (int i = 0; i < 8; i++) live[16 + i] = play[WWHD_PLAY_START_STAGE_NAME_OFFSET + i];
    put32(24, f32_bits(link_x));
    put32(28, f32_bits(link_y));
    put32(32, f32_bits(link_z));
    live[36] = (u8)((u16)link_yaw >> 8); live[37] = (u8)link_yaw; live[38] = 0; live[39] = 0;
    const volatile u8* data = (const volatile u8*)(save + SAVE_DATA);
    for (u32 i = 0; i < SAVE_DATA_N; i++) live[40u + i] = data[i];
    const volatile u8* mem = (const volatile u8*)(save + SAVE_MEMBIT);
    for (u32 i = 0; i < 0x24u; i++) live[40u + SAVE_DATA_N + i] = mem[i];
    wwhd_file_write("live.bin", live, LIVE_SIZE);
}

static void emit(u32 list) {
    wwhd_hud_emit(list, &hud_el);
}

static void phone_map_hud(u32 list) {
    unsigned long long epoch = wwhd_hud_epoch();
    if (epoch != cached_epoch) { /* full state load: old handles are invalid */
        cached_epoch = epoch;
        qr_tex = 0u;
        qr_failed = 0;
        png_name[0] = '\0';
    }
    unsigned long long r = wwhd_config_changed("show_qr");
    if (r != opt_rev) {
        opt_rev = r;
        opt_show = wwhd_config_bool("show_qr", 1);
    }
    unsigned long long step = wwhd_logic_step();
    if (step - last_live_step >= 30u) { /* about once a second, in play and in menus */
        last_live_step = step;
        write_live(step);
    }
    if (!opt_show || !in_start_menu()) return;

    if (qr_tex == 0u || step - last_read_step > 150u) { /* about every 5 s while the menu is open */
        last_read_step = step;
        refresh_qr();
    }
    if (qr_tex == 0u) return;

    const f32 x = 1280.0f - QR_MARGIN - QR_SIZE;
    const f32 y = 720.0f - QR_MARGIN - QR_SIZE;

    memset(&hud_el, 0, sizeof(hud_el)); /* white card behind caption + code */
    hud_el.kind = WWHD_HUD_RECT;
    hud_el.anchor = WWHD_HUD_BOTTOM_RIGHT;
    hud_el.x = x - 4.0f;
    hud_el.y = y - CAPTION_H - 8.0f;
    hud_el.w = QR_SIZE + 8.0f;
    hud_el.h = QR_SIZE + CAPTION_H + 12.0f;
    hud_el.thickness = 1.0f;
    hud_el.rgba = 0xFFFFFFF0u;
    emit(list);

    memset(&hud_el, 0, sizeof(hud_el));
    hud_el.kind = WWHD_HUD_TEXT;
    hud_el.anchor = WWHD_HUD_BOTTOM_RIGHT;
    hud_el.x = x + 4.0f;
    hud_el.y = y - CAPTION_H - 5.0f;
    hud_el.size = CAPTION_H;
    hud_el.thickness = 1.0f;
    hud_el.rgba = 0x0B3A5CFFu;
    hud_el.text = caption;
    hud_el.text_bytes = sizeof(caption) - 1u;
    emit(list);

    memset(&hud_el, 0, sizeof(hud_el));
    hud_el.kind = WWHD_HUD_IMAGE;
    hud_el.anchor = WWHD_HUD_BOTTOM_RIGHT;
    hud_el.x = x;
    hud_el.y = y;
    hud_el.w = QR_SIZE;
    hud_el.h = QR_SIZE;
    hud_el.thickness = 1.0f;
    hud_el.u1 = 1.0f;
    hud_el.v1 = 1.0f;
    hud_el.rgba = 0xFFFFFFFFu;
    hud_el.image = qr_tex;
    emit(list);
}

/* Register the HUD callback once, from Link's update (the game is running a save then). */
WWHD_HOOK(WWHD_ADDR_daPy_Execute, phone_map_step, (void* link_ptr)) {
    fopAc_ac_c* link = (fopAc_ac_c*)link_ptr;
    if (valid_ptr((u32)link)) {
        link_x = link->current.pos.x;
        link_y = link->current.pos.y;
        link_z = link->current.pos.z;
        link_yaw = link->shape_angle.y;
        link_room = link->current.roomNo;
        last_link_step = wwhd_logic_step();
    }
    if (!hud_registered) {
        hud_registered = 1;
        u32 ok = wwhd_hud_register(phone_map_hud, WWHD_HUD_TV);
        wwhd_log_int("wwhd-phone-map: v0.3.0 hud_register =", (int)ok);
    }
}
