#ifndef TAISHEN_HOST_H
#define TAISHEN_HOST_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef enum {
    TaishenHostSettings,
    TaishenHostLanguage,
    TaishenHostTraditional,
    TaishenHostShuangpin,
    TaishenHostPunctuation,
    TaishenHostToolbar,
    TaishenHostVoice
} TaishenHostCommand;

void *taishen_session_create(void *controller);
void taishen_session_destroy(void *session);
void taishen_session_activate(const void *session, const void *client);
void taishen_session_deactivate(const void *session, const void *client);
void taishen_session_commit(const void *session, const void *client);
bool taishen_session_handle(const void *session, const void *event, const void *client);
void taishen_session_command(const void *session, TaishenHostCommand command);
void *taishen_session_menu(const void *session);
void taishen_settings_dialog_result(uint64_t ticket, const char *response);
void taishen_voice_health_result(uint64_t ticket, bool settings, bool ready);
void taishen_microphone_permission_result(uint64_t ticket, bool granted);
void taishen_microphone_frame(uint64_t ticket, const float *samples, size_t count);

#endif
