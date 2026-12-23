#define WLR_USE_UNSTABLE
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
#include <wlr/backend/headless.h>
#include <wlr/render/wlr_renderer.h>
#include <wlr/types/wlr_compositor.h>
#include <wlr/types/wlr_data_device.h>
#include <wlr/types/wlr_pointer_gestures_v1.h>
#include <wlr/types/wlr_seat.h>
#include <wlr/types/wlr_subcompositor.h>
#include <wlr/types/wlr_viewporter.h>
#include <wlr/types/wlr_xdg_shell.h>

static struct wlr_pointer_gestures_v1 *gestures;
static struct wlr_seat *seat;
static struct wlr_output *output;
static struct wlr_xdg_toplevel *view;
static struct wl_event_source *timer;
static int presses;

static void axis(uint32_t time, enum wl_pointer_axis axis, double value) {
    wlr_seat_pointer_notify_axis(seat, time, axis, value, 0,
        WL_POINTER_AXIS_SOURCE_FINGER, WL_POINTER_AXIS_RELATIVE_DIRECTION_IDENTICAL);
    wlr_seat_pointer_notify_frame(seat);
}

static void enter(void) {
    struct wlr_surface *surface = view->base->surface;
    if (getenv("ND_TEST_SUBSURFACE")) {
        struct wl_list *children = &surface->current.subsurfaces_above;
        assert(!wl_list_empty(children));
        struct wlr_subsurface *overlay = wl_container_of(children->next, overlay, current.link);
        surface = overlay->surface;
    }
    wlr_seat_pointer_notify_enter(seat, surface, 150, 150);
    wlr_seat_pointer_notify_frame(seat);
}

static void button(uint32_t time, enum wl_pointer_button_state state) {
    const uint32_t left = 0x110;
    presses += state == WL_POINTER_BUTTON_STATE_PRESSED;
    wlr_seat_pointer_notify_button(seat, time, left, state);
    wlr_seat_pointer_notify_frame(seat);
}

/* wlr_seat_pointer_enter, unlike the notify call, changes the focus during a press. */
static void focus(struct wlr_surface *surface, double x, double y) {
    wlr_seat_pointer_enter(seat, surface, x, y);
    wlr_seat_pointer_send_frame(seat);
}

static void motion(uint32_t time, double x, double y) {
    wlr_seat_pointer_notify_motion(seat, time, x, y);
    wlr_seat_pointer_notify_frame(seat);
}

/* The window's frame right of it. */
static struct wlr_surface *right_edge(void) {
    struct wlr_surface *surface = view->base->surface;
    struct wlr_subsurface *piece;
    wl_list_for_each(piece, &surface->current.subsurfaces_below, current.link) {
        if (piece->current.x > surface->current.width / 2 && piece->current.y > 0 &&
                piece->current.y < surface->current.height / 2)
            return piece->surface;
    }
    assert(!"the window has no frame");
}

static void drag_requested(struct wl_listener *listener, void *data) {
    struct wlr_seat_request_start_drag_event *event = data;
    assert(wlr_seat_validate_pointer_grab_serial(seat, NULL, event->serial));
    printf("drag after press %d:", presses);
    char **type;
    wl_array_for_each(type, &event->drag->source->mime_types) printf(" %s", *type);
    printf("\n");
    fflush(stdout);
    wlr_data_source_destroy(event->drag->source);
}

static void drag_out(int frame, uint32_t t) {
    struct wlr_surface *window = view->base->surface;
    switch (frame) {
    /* The compositor takes the first press over: a leave, and the pointer back later. */
    case 0: focus(window, 100, 90); break;
    case 2: button(t, WL_POINTER_BUTTON_STATE_PRESSED); break;
    case 4: motion(t, 140, 100); break;
    case 6: motion(t, 180, 110); break;
    case 8: focus(NULL, 0, 0); break;
    case 10: button(t, WL_POINTER_BUTTON_STATE_RELEASED); break;
    case 16: focus(right_edge(), 6, 20); break;
    case 18: motion(t, 8, 20); break;
    /* The second goes out across the frame. */
    case 24: focus(window, 100, 90); break;
    case 26: button(t, WL_POINTER_BUTTON_STATE_PRESSED); break;
    case 28: motion(t, 140, 100); break;
    case 30: motion(t, 460, 110); break;
    case 32: focus(right_edge(), 3.5, 20); break;
    case 34: motion(t, 6, 20); break;
    case 36: focus(window, 510, 60); break;
    case 38: motion(t, 530, 60); break;
    }
}

static int tick(void *unused) {
    static int frame;
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    uint32_t t = now.tv_sec * 1000 + now.tv_nsec / 1000000;
    wlr_surface_send_frame_done(view->base->surface, &now);
    if (getenv("ND_TEST_DRAG")) {
        if (frame == 60) {
            wlr_xdg_toplevel_send_close(view);
            return 0;
        }
        drag_out(frame++, t);
        wl_event_source_timer_update(timer, 30);
        return 0;
    }
    switch (frame++) {
    case 0: enter(); break;
    case 3: wlr_pointer_gestures_v1_send_pinch_begin(gestures, seat, t, 2); break;
    case 4: wlr_pointer_gestures_v1_send_pinch_update(gestures, seat, t, 0, 0, 1.25, 12); break;
    case 5: wlr_pointer_gestures_v1_send_pinch_update(gestures, seat, t, 0, 0, 1.5, -4); break;
    case 6: wlr_pointer_gestures_v1_send_pinch_end(gestures, seat, t, false); break;
    case 7: wlr_pointer_gestures_v1_send_pinch_begin(gestures, seat, t, 2); break;
    case 8: wlr_pointer_gestures_v1_send_pinch_end(gestures, seat, t, true); break;
    case 9: wlr_pointer_gestures_v1_send_swipe_begin(gestures, seat, t, 3); break;
    case 10: wlr_pointer_gestures_v1_send_swipe_update(gestures, seat, t, 300, 0); break;
    case 11: wlr_pointer_gestures_v1_send_swipe_end(gestures, seat, t, false); break;
    case 12: case 13: case 14: axis(t, WL_POINTER_AXIS_HORIZONTAL_SCROLL, -80.25); break;
    case 15: axis(t, WL_POINTER_AXIS_HORIZONTAL_SCROLL, 0); break;
    case 16: axis(t, WL_POINTER_AXIS_HORIZONTAL_SCROLL, 300); break;
    case 17:
        wlr_seat_pointer_notify_clear_focus(seat);
        wlr_seat_pointer_notify_frame(seat);
        break;
    case 18: enter(); break;
    case 19: case 20: case 21: case 22: axis(t, WL_POINTER_AXIS_VERTICAL_SCROLL, 22.5); break;
    case 23: axis(t, WL_POINTER_AXIS_VERTICAL_SCROLL, 0); break;
    case 27: wlr_pointer_gestures_v1_send_hold_begin(gestures, seat, t, 1); break;
    case 30: wlr_pointer_gestures_v1_send_hold_end(gestures, seat, t, false); break;
    case 60: wlr_xdg_toplevel_send_close(view); return 0;
    }
    wl_event_source_timer_update(timer, 16);
    return 0;
}

static void committed(struct wl_listener *listener, void *data) {
    if (view->base->initial_commit) {
        wlr_xdg_toplevel_set_size(view, 480, 320);
        wlr_xdg_toplevel_set_activated(view, true);
    }
}

static void mapped(struct wl_listener *listener, void *data) {
    wlr_surface_send_enter(view->base->surface, output);
    wl_event_source_timer_update(timer, 250);
}

static struct wl_listener commit = { .notify = committed };
static struct wl_listener map = { .notify = mapped };

static void destroyed(struct wl_listener *listener, void *data) {
    wl_list_remove(&map.link);
    wl_list_remove(&commit.link);
    wl_list_remove(&listener->link);
    wl_event_source_timer_update(timer, 0);
    view = NULL;
}

static void toplevel(struct wl_listener *listener, void *data) {
    static struct wl_listener destroy = { .notify = destroyed };
    view = data;
    wl_signal_add(&view->events.destroy, &destroy);
    wl_signal_add(&view->base->surface->events.commit, &commit);
    wl_signal_add(&view->base->surface->events.map, &map);
}

int main(void) {
    struct wl_display *display = wl_display_create();
    struct wl_event_loop *loop = wl_display_get_event_loop(display);
    struct wlr_backend *backend = wlr_headless_backend_create(loop);
    struct wlr_renderer *renderer = wlr_renderer_autocreate(backend);
    assert(renderer && wlr_renderer_init_wl_display(renderer, display));
    wlr_compositor_create(display, 6, renderer);
    wlr_subcompositor_create(display);
    wlr_data_device_manager_create(display);
    wlr_viewporter_create(display);
    struct wlr_xdg_shell *shell = wlr_xdg_shell_create(display, 6);
    struct wl_listener created = { .notify = toplevel };
    wl_signal_add(&shell->events.new_toplevel, &created);
    seat = wlr_seat_create(display, "test");
    wlr_seat_set_capabilities(seat, WL_SEAT_CAPABILITY_POINTER);
    struct wl_listener drag = { .notify = drag_requested };
    wl_signal_add(&seat->events.request_start_drag, &drag);
    gestures = wlr_pointer_gestures_v1_create(display);
    output = wlr_headless_add_output(backend, 1000, 700);
    assert(wlr_backend_start(backend));
    wlr_output_create_global(output, display);
    timer = wl_event_loop_add_timer(loop, tick, NULL);
    assert(wl_display_add_socket(display, "nd-test") == 0);
    wl_display_run(display);
}
