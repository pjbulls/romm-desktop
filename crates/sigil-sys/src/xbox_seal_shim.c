// SPDX-License-Identifier: GPL-3.0-or-later
/*
 * A plain C face on Sigil's Xbox re-signer (vendor/argosy-sigil/src/xbox_seal.h).
 * That header is internal to Sigil, so this lives outside vendor/: if an update
 * changes the interface, this file stops compiling instead of the Rust bindings
 * silently disagreeing with it.
 */
#include "xbox_seal.h"

#include <stdlib.h>
#include <string.h>

typedef struct {
    const char *name; /* as in a Sigil unit: UDATA/<title id>/... */
    uint8_t    *data; /* re-signed in place; the length never changes */
    size_t      len;
} romm_xbox_file;

static void console_of(sigil_xbox_console *c, const uint8_t *title, const uint8_t *hd) {
    memset(c, 0, sizeof(*c));
    memcpy(c->title, title, SIGIL_XBOX_KEY);
    if (hd) {
        memcpy(c->hd, hd, SIGIL_XBOX_KEY);
        c->has_hd = true;
    }
}

/*
 * Re-signs `files` from one console's keys to another's. A null `*_hd` means that
 * console's hard-drive key isn't known. `loose[i]` is set for a file holding
 * bytes no signature that was found accounts for.
 */
int romm_xbox_reseal(const romm_xbox_file *files, size_t count,
                     const uint8_t *from_title, const uint8_t *from_hd,
                     const uint8_t *to_title, const uint8_t *to_hd,
                     size_t *locked, uint8_t *loose) {
    sigil_xbox_console from, to;
    sigil_zip_member *members;
    bool *flags;
    int rc = SIGIL_OK;

    console_of(&from, from_title, from_hd);
    console_of(&to, to_title, to_hd);

    members = (sigil_zip_member *)calloc(count ? count : 1, sizeof(*members));
    flags = (bool *)calloc(count ? count : 1, sizeof(*flags));
    if (!members || !flags) {
        rc = SIGIL_ERR_OOM;
    }
    for (size_t i = 0; rc == SIGIL_OK && i < count; i++) {
        if (strlen(files[i].name) >= sizeof(members[i].name)) {
            rc = SIGIL_ERR_INVALID_ARG;
            break;
        }
        strcpy(members[i].name, files[i].name);
        members[i].data = files[i].data;
        members[i].len = files[i].len;
    }

    /* Look before writing: with no key to lock them to, Sigil would write an
     * uninitialised value over the console-locked signatures. */
    if (rc == SIGIL_OK) {
        rc = sigil_xbox_reseal(members, count, &from, NULL, locked, flags);
    }
    if (rc == SIGIL_OK && *locked && !to.has_hd) {
        rc = SIGIL_ERR_NEEDS_KEY;
    }
    if (rc == SIGIL_OK) {
        rc = sigil_xbox_reseal(members, count, &from, &to, locked, flags);
    }
    for (size_t i = 0; rc == SIGIL_OK && i < count; i++) {
        loose[i] = flags[i] ? 1 : 0;
    }

    free(members);
    free(flags);
    return rc;
}
