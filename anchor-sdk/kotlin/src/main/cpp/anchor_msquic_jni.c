#include <jni.h>
#include <android/log.h>
#include <netdb.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include "msquic.h"

#define ANCHOR_ALPN "anchor/2"
#define ANCHOR_EVENT_CONNECTED 0x1u
#define ANCHOR_EVENT_FAILED 0x2u
#define ANCHOR_EVENT_CLOSED 0x4u
#define ANCHOR_LOG_TAG "AnchorMsQuic"

/*
 * A screen IDR is commonly 150-600 KiB. MsQuic's default per-stream receive
 * window is only 64 KiB, which makes a desktop sender stop repeatedly while
 * the receiver advertises more credit. That is reasonable for RPC traffic,
 * but it turns one IDR into seconds of head-of-line blocking on a local Wi-Fi
 * link. This is the receive window advertised by Android to its peer, not an
 * application queue: received bytes are still copied into, and promptly
 * consumed from, the JNI event queue below.
 *
 * The window is also the sender's latency bound. A QUIC stream write completes
 * as soon as the bytes fit in the peer's credit, so unconsumed window is
 * standing queue on a live video stream: 4 MiB is ~600 ms of buffered frames
 * on a 55 Mbps link, and the sender cannot drop the stale frames sitting in
 * it. Size the window for a couple of large access units instead. It stays far
 * above the path's bandwidth-delay product (~35 KiB at 55 Mbps and 5 ms), so
 * throughput is unaffected, while a saturated path now blocks the desktop
 * writer and lets its replaceable-frame queue discard old screen content.
 */
#define ANCHOR_STREAM_RECEIVE_WINDOW (512u * 1024u)
// ACK quickly so the peer's RTT/loss feedback loop tracks LAN conditions
// instead of MsQuic's 25 ms default delay.
#define ANCHOR_MAX_ACK_DELAY_MS 5u
/*
 * How much a file may have on its way, alone and together with everything
 * else. It counts until the peer confirms it, so too little leaves a busy
 * Wi-Fi link idle: 4 MiB took up to twice as long as 16 MiB.
 */
#define ANCHOR_STREAM_SEND_LIMIT (16u * 1024u * 1024u)
#define ANCHOR_TOTAL_SEND_LIMIT (32u * 1024u * 1024u)
/* How much of one stream is handed to Kotlin at a time, when that much is waiting. */
#define ANCHOR_MAX_JOINED_BYTES (256u * 1024u)
/* Below MsQuic's default of 0x7FFF, so other streams are sent first. */
#define ANCHOR_FILE_STREAM_PRIORITY 0x3FFFu

typedef struct anchor_listener_s anchor_listener_t;

typedef struct anchor_connection_s {
    const QUIC_API_TABLE *api;
    HQUIC registration;
    HQUIC configuration;
    HQUIC connection;
    anchor_listener_t *listener;
    int is_inbound;
    int connected;
    int has_control_stream;
    uint64_t control_stream_id;
    int enqueued_for_accept;
    uint8_t *peer_cert_der;
    uint32_t peer_cert_der_len;
    struct anchor_connection_s *in_flight_next;
    atomic_uint pending_events;
    /* The Kotlin transport to wake, and whether it was woken since its last poll. */
    jobject waker;
    atomic_int woken;
    atomic_ullong close_code;
    pthread_mutex_t lock;
    pthread_cond_t shutdown_complete;
    int shutdown_finished;
    struct anchor_stream_s *streams;
    /* Bytes given to MsQuic that it still holds, and whether a sender waits for them to go. */
    uint64_t unsent_bytes;
    int sender_waiting;
    struct anchor_event_s *event_head;
    struct anchor_event_s *event_tail;
    /* All queue accounting is protected by `lock`.  These counters describe
     * the JNI handoff queue, not MsQuic's internal buffers.  In particular,
     * they must never be used as a reason to discard reliable stream data. */
    uint64_t queued_event_count;
    uint64_t queued_event_bytes;
    uint64_t queued_event_high_water_count;
    uint64_t queued_event_high_water_bytes;
    uint64_t enqueued_event_count;
    uint64_t enqueued_event_bytes;
    uint64_t dequeued_event_count;
    uint64_t dequeued_event_bytes;
    uint64_t poll_count;
    uint64_t poll_event_count;
    uint64_t poll_byte_count;
    char error[128];
} anchor_connection_t;

typedef struct anchor_accepted_node_s {
    anchor_connection_t *conn;
    struct anchor_accepted_node_s *next;
} anchor_accepted_node_t;

struct anchor_listener_s {
    const QUIC_API_TABLE *api;
    HQUIC registration;
    HQUIC configuration;
    HQUIC listener;
    uint16_t local_port;
    pthread_mutex_t lock;
    pthread_cond_t cond;
    int stop_finished;
    int closed;
    int refcount;
    int in_flight;
    anchor_connection_t *in_flight_head;
    anchor_accepted_node_t *accepted_head;
    anchor_accepted_node_t *accepted_tail;
    /* The Kotlin listener to wake when a connection is ready to accept. */
    jobject waker;
};

typedef struct anchor_stream_s {
    anchor_connection_t *owner;
    HQUIC handle;
    uint64_t id;
    int started;
    QUIC_STATUS start_status;
    uint64_t unsent_bytes;
    struct anchor_stream_s *next;
} anchor_stream_t;

typedef enum anchor_event_kind_e {
    ANCHOR_EVENT_STREAM_DATA,
    ANCHOR_EVENT_DATAGRAM,
} anchor_event_kind_t;

typedef struct anchor_event_s {
    anchor_event_kind_t kind;
    uint64_t stream_id;
    uint8_t *bytes;
    uint32_t length;
    int finished;
    struct anchor_event_s *next;
} anchor_event_t;

typedef struct anchor_send_s {
    QUIC_BUFFER buffer;
    uint8_t bytes[];
} anchor_send_t;

static void anchor_push_payload(anchor_connection_t *anchor, anchor_event_kind_t kind,
    uint64_t stream_id, const QUIC_BUFFER *buffers, uint32_t buffer_count,
    QUIC_RECEIVE_FLAGS flags);
static void anchor_set_error(anchor_connection_t *anchor, const char *message, QUIC_STATUS status);
static void anchor_wait_for_shutdown(anchor_connection_t *anchor);
static void anchor_listener_release(anchor_listener_t *listener);
static void anchor_connection_close_and_free(anchor_connection_t *anchor, QUIC_CONNECTION_SHUTDOWN_FLAGS flags);
static QUIC_STATUS QUIC_API anchor_stream_callback(HQUIC stream, void *context,
    QUIC_STREAM_EVENT *event);

static JavaVM *anchor_vm;
static jmethodID anchor_wake_method;
static jmethodID anchor_send_room_method;
static jmethodID anchor_stream_sent_method;
static jclass anchor_list_class;
static jmethodID anchor_list_constructor;
static jmethodID anchor_list_add;
static jclass anchor_stream_data_class;
static jmethodID anchor_stream_data_constructor;
static jclass anchor_datagram_class;
static jmethodID anchor_datagram_constructor;
static jmethodID anchor_listener_wake_method;
static pthread_key_t anchor_detach_key;

static void anchor_detach_thread(void *unused) {
    (void)unused;
    (*anchor_vm)->DetachCurrentThread(anchor_vm);
}

/* Looks up a class and its constructor once, as every packet needs them. */
static int anchor_find_method(JNIEnv *env, const char *name, const char *signature,
    jclass *type, jmethodID *constructor) {
    jclass found = (*env)->FindClass(env, name);
    if (found == NULL) return 0;
    *type = (*env)->NewGlobalRef(env, found);
    (*env)->DeleteLocalRef(env, found);
    if (*type == NULL) return 0;
    *constructor = (*env)->GetMethodID(env, *type, "<init>", signature);
    return *constructor != NULL;
}

JNIEXPORT jint JNICALL JNI_OnLoad(JavaVM *vm, void *reserved) {
    (void)reserved;
    anchor_vm = vm;
    if (pthread_key_create(&anchor_detach_key, anchor_detach_thread) != 0) return JNI_ERR;
    JNIEnv *env = NULL;
    if ((*vm)->GetEnv(vm, (void **)&env, JNI_VERSION_1_6) != JNI_OK ||
        !anchor_find_method(env, "java/util/ArrayList", "()V", &anchor_list_class, &anchor_list_constructor) ||
        !anchor_find_method(env, "org/anchor/sdk/QuicEvent$StreamData", "(J[BZ)V",
            &anchor_stream_data_class, &anchor_stream_data_constructor) ||
        !anchor_find_method(env, "org/anchor/sdk/QuicEvent$Datagram", "([B)V",
            &anchor_datagram_class, &anchor_datagram_constructor)) return JNI_ERR;
    anchor_list_add = (*env)->GetMethodID(env, anchor_list_class, "add", "(Ljava/lang/Object;)Z");
    if (anchor_list_add == NULL) return JNI_ERR;
    return JNI_VERSION_1_6;
}

/* MsQuic's threads stay attached until they exit. */
static JNIEnv *anchor_env(void) {
    JNIEnv *env = NULL;
    if ((*anchor_vm)->GetEnv(anchor_vm, (void **)&env, JNI_VERSION_1_6) == JNI_OK) return env;
    if ((*anchor_vm)->AttachCurrentThreadAsDaemon(anchor_vm, &env, NULL) != JNI_OK) return NULL;
    pthread_setspecific(anchor_detach_key, env);
    return env;
}

static void anchor_call_waker(jobject waker, jmethodID method) {
    JNIEnv *env = waker != NULL ? anchor_env() : NULL;
    if (env == NULL) return;
    (*env)->CallVoidMethod(env, waker, method);
    if ((*env)->ExceptionCheck(env)) (*env)->ExceptionClear(env);
}

static void anchor_drop_waker(jobject waker) {
    JNIEnv *env = waker != NULL ? anchor_env() : NULL;
    if (env != NULL) (*env)->DeleteGlobalRef(env, waker);
}

/* Tells Kotlin there is something to poll, once until it polls. */
static void anchor_wake(anchor_connection_t *anchor) {
    if (atomic_exchange(&anchor->woken, 1) != 0) return;
    pthread_mutex_lock(&anchor->lock);
    jobject waker = anchor->waker;
    pthread_mutex_unlock(&anchor->lock);
    anchor_call_waker(waker, anchor_wake_method);
}

static void anchor_raise(anchor_connection_t *anchor, unsigned int event) {
    atomic_fetch_or(&anchor->pending_events, event);
    anchor_wake(anchor);
}

/*
 * Counts bytes that left the queue, or all of them once the stream has closed.
 * Wakes waiting senders when that can have made room.
 */
static void anchor_sent(anchor_connection_t *anchor, anchor_stream_t *stream, uint64_t bytes, int closed) {
    jobject waker = NULL;
    pthread_mutex_lock(&anchor->lock);
    int was_full = anchor->unsent_bytes >= ANCHOR_TOTAL_SEND_LIMIT;
    if (closed || bytes > stream->unsent_bytes) bytes = stream->unsent_bytes;
    anchor->unsent_bytes -= bytes;
    stream->unsent_bytes -= bytes;
    if (anchor->sender_waiting && (closed || (anchor->unsent_bytes < ANCHOR_TOTAL_SEND_LIMIT &&
            (was_full || stream->unsent_bytes <= ANCHOR_STREAM_SEND_LIMIT / 4 * 3)))) {
        anchor->sender_waiting = 0;
        waker = anchor->waker;
    }
    pthread_mutex_unlock(&anchor->lock);
    anchor_call_waker(waker, anchor_send_room_method);
}

/* Tells Kotlin whether the peer has everything that was sent on a stream. */
static void anchor_report_sent(anchor_connection_t *anchor, uint64_t stream_id, int all) {
    pthread_mutex_lock(&anchor->lock);
    jobject waker = anchor->waker;
    pthread_mutex_unlock(&anchor->lock);
    JNIEnv *env = waker != NULL ? anchor_env() : NULL;
    if (env == NULL) return;
    (*env)->CallVoidMethod(env, waker, anchor_stream_sent_method, (jlong)stream_id, (jboolean)(all != 0));
    if ((*env)->ExceptionCheck(env)) (*env)->ExceptionClear(env);
}

static void anchor_unlink_in_flight_locked(anchor_listener_t *listener, anchor_connection_t *conn) {
    anchor_connection_t **cursor = &listener->in_flight_head;
    while (*cursor != NULL && *cursor != conn) cursor = &(*cursor)->in_flight_next;
    if (*cursor == conn) {
        *cursor = conn->in_flight_next;
        conn->in_flight_next = NULL;
    }
}

static void anchor_listener_release(anchor_listener_t *listener) {
    if (listener == NULL) return;
    int should_free = 0;
    pthread_mutex_lock(&listener->lock);
    listener->refcount--;
    if (listener->refcount == 0) {
        should_free = 1;
    }
    pthread_mutex_unlock(&listener->lock);
    if (!should_free) return;
    if (listener->configuration != NULL) listener->api->ConfigurationClose(listener->configuration);
    if (listener->registration != NULL) listener->api->RegistrationClose(listener->registration);
    if (listener->api != NULL) MsQuicClose(listener->api);
    pthread_cond_destroy(&listener->cond);
    pthread_mutex_destroy(&listener->lock);
    free(listener);
}

static void anchor_maybe_enqueue_inbound(anchor_connection_t *anchor) {
    if (!anchor->is_inbound || anchor->listener == NULL) return;
    anchor_listener_t *listener = anchor->listener;
    pthread_mutex_lock(&anchor->lock);
    if (!anchor->connected || !anchor->has_control_stream || anchor->enqueued_for_accept) {
        pthread_mutex_unlock(&anchor->lock);
        return;
    }
    anchor->enqueued_for_accept = 1;
    pthread_mutex_unlock(&anchor->lock);

    anchor_accepted_node_t *node = calloc(1, sizeof(*node));
    if (node == NULL) {
        pthread_mutex_lock(&anchor->lock);
        anchor->enqueued_for_accept = 0;
        pthread_mutex_unlock(&anchor->lock);
        anchor->api->ConnectionShutdown(anchor->connection, QUIC_CONNECTION_SHUTDOWN_FLAG_SILENT, 0);
        return;
    }
    node->conn = anchor;

    pthread_mutex_lock(&listener->lock);
    if (listener->closed) {
        pthread_mutex_unlock(&listener->lock);
        free(node);
        pthread_mutex_lock(&anchor->lock);
        anchor->enqueued_for_accept = 0;
        pthread_mutex_unlock(&anchor->lock);
        anchor->api->ConnectionShutdown(anchor->connection, QUIC_CONNECTION_SHUTDOWN_FLAG_SILENT, 0);
        return;
    }
    anchor_unlink_in_flight_locked(listener, anchor);
    listener->in_flight--;
    if (listener->accepted_tail == NULL) {
        listener->accepted_head = node;
    } else {
        listener->accepted_tail->next = node;
    }
    listener->accepted_tail = node;
    pthread_cond_broadcast(&listener->cond);
    jobject waker = listener->waker;
    pthread_mutex_unlock(&listener->lock);
    anchor_call_waker(waker, anchor_listener_wake_method);
}

static void anchor_push_event(anchor_connection_t *anchor, anchor_event_t *event) {
    pthread_mutex_lock(&anchor->lock);
    if (anchor->event_tail == NULL) {
        anchor->event_head = event;
    } else {
        anchor->event_tail->next = event;
    }
    anchor->event_tail = event;
    anchor->queued_event_count++;
    anchor->queued_event_bytes += event->length;
    if (anchor->queued_event_count > anchor->queued_event_high_water_count) {
        anchor->queued_event_high_water_count = anchor->queued_event_count;
    }
    if (anchor->queued_event_bytes > anchor->queued_event_high_water_bytes) {
        anchor->queued_event_high_water_bytes = anchor->queued_event_bytes;
    }
    anchor->enqueued_event_count++;
    anchor->enqueued_event_bytes += event->length;
    pthread_mutex_unlock(&anchor->lock);
    anchor_wake(anchor);
}

static void anchor_push_payload(anchor_connection_t *anchor, anchor_event_kind_t kind,
    uint64_t stream_id, const QUIC_BUFFER *buffers, uint32_t buffer_count,
    QUIC_RECEIVE_FLAGS flags) {
    size_t total = 0;
    int too_large = 0;
    for (uint32_t i = 0; i < buffer_count; i++) {
        if (buffers[i].Length > UINT32_MAX - total) {
            too_large = 1;
            break;
        }
        total += buffers[i].Length;
    }
    if (too_large || total > UINT32_MAX) {
        anchor_set_error(anchor, "received payload is too large", QUIC_STATUS_BUFFER_TOO_SMALL);
        return;
    }
    anchor_event_t *event = calloc(1, sizeof(*event));
    if (event == NULL || (total != 0 && (event->bytes = malloc(total)) == NULL)) {
        free(event);
        anchor_set_error(anchor, "could not allocate received payload", QUIC_STATUS_OUT_OF_MEMORY);
        return;
    }
    event->kind = kind;
    event->stream_id = stream_id;
    event->length = (uint32_t)total;
    event->finished = (flags & QUIC_RECEIVE_FLAG_FIN) != 0;
    size_t offset = 0;
    if (total != 0) {
        for (uint32_t i = 0; i < buffer_count; i++) {
            memcpy(event->bytes + offset, buffers[i].Buffer, buffers[i].Length);
            offset += buffers[i].Length;
        }
    }
    anchor_push_event(anchor, event);
}

static void anchor_set_error(anchor_connection_t *anchor, const char *message, QUIC_STATUS status) {
    snprintf(anchor->error, sizeof(anchor->error), "%s: 0x%08x", message, (unsigned int)status);
    __android_log_print(ANDROID_LOG_ERROR, ANCHOR_LOG_TAG, "%s", anchor->error);
    anchor_raise(anchor, ANCHOR_EVENT_FAILED);
}

/*
 * MsQuic invokes SHUTDOWN_COMPLETE asynchronously.  Do not use a timeout
 * here: destroying `lock` while that callback is still possible turns a
 * recoverable connection failure into a process-aborting use-after-free.
 */
static void anchor_wait_for_shutdown(anchor_connection_t *anchor) {
    pthread_mutex_lock(&anchor->lock);
    while (!anchor->shutdown_finished) {
        (void)pthread_cond_wait(&anchor->shutdown_complete, &anchor->lock);
    }
    pthread_mutex_unlock(&anchor->lock);
}

static QUIC_STATUS QUIC_API anchor_connection_callback(
    HQUIC connection, void *context, QUIC_CONNECTION_EVENT *event) {
    anchor_connection_t *anchor = context;
    switch (event->Type) {
    case QUIC_CONNECTION_EVENT_PEER_CERTIFICATE_RECEIVED: {
        const QUIC_BUFFER *cert_buf =
            (const QUIC_BUFFER *)event->PEER_CERTIFICATE_RECEIVED.Certificate;
        if (cert_buf == NULL || cert_buf->Buffer == NULL ||
            cert_buf->Length == 0 || cert_buf->Length > 16384) {
            __android_log_print(ANDROID_LOG_ERROR, ANCHOR_LOG_TAG,
                "rejecting peer without a valid leaf certificate");
            return QUIC_STATUS_BAD_CERTIFICATE;
        }
        uint8_t *copy = malloc(cert_buf->Length);
        if (copy == NULL) {
            return QUIC_STATUS_OUT_OF_MEMORY;
        }
        memcpy(copy, cert_buf->Buffer, cert_buf->Length);
        pthread_mutex_lock(&anchor->lock);
        free(anchor->peer_cert_der);
        anchor->peer_cert_der = copy;
        anchor->peer_cert_der_len = cert_buf->Length;
        pthread_mutex_unlock(&anchor->lock);
        break;
    }
    case QUIC_CONNECTION_EVENT_CONNECTED:
        __android_log_print(ANDROID_LOG_INFO, ANCHOR_LOG_TAG, "connected; negotiated ALPN length=%u", event->CONNECTED.NegotiatedAlpnLength);
        if (event->CONNECTED.NegotiatedAlpnLength != strlen(ANCHOR_ALPN) ||
            memcmp(event->CONNECTED.NegotiatedAlpn, ANCHOR_ALPN, strlen(ANCHOR_ALPN)) != 0) {
            anchor_set_error(anchor, "peer negotiated an unexpected ALPN", QUIC_STATUS_ALPN_NEG_FAILURE);
            anchor->api->ConnectionShutdown(connection, QUIC_CONNECTION_SHUTDOWN_FLAG_NONE, 0);
        } else {
            anchor_raise(anchor, ANCHOR_EVENT_CONNECTED);
            if (anchor->is_inbound) {
                pthread_mutex_lock(&anchor->lock);
                anchor->connected = 1;
                pthread_mutex_unlock(&anchor->lock);
                anchor_maybe_enqueue_inbound(anchor);
            }
        }
        break;
    case QUIC_CONNECTION_EVENT_PEER_STREAM_STARTED: {
        anchor_stream_t *stream = calloc(1, sizeof(*stream));
        if (stream == NULL) {
            anchor->api->StreamShutdown(event->PEER_STREAM_STARTED.Stream,
                QUIC_STREAM_SHUTDOWN_FLAG_ABORT, 0);
            break;
        }
        stream->owner = anchor;
        stream->handle = event->PEER_STREAM_STARTED.Stream;
        uint32_t id_length = sizeof(stream->id);
        if (QUIC_FAILED(anchor->api->GetParam(stream->handle, QUIC_PARAM_STREAM_ID,
                &id_length, &stream->id))) {
            free(stream);
            anchor->api->StreamShutdown(event->PEER_STREAM_STARTED.Stream,
                QUIC_STREAM_SHUTDOWN_FLAG_ABORT, 0);
            break;
        }
        anchor->api->SetCallbackHandler(stream->handle, (void *)anchor_stream_callback, stream);
        int should_check_enqueue = 0;
        pthread_mutex_lock(&anchor->lock);
        stream->next = anchor->streams;
        anchor->streams = stream;
        if (anchor->is_inbound && !anchor->has_control_stream) {
            anchor->has_control_stream = 1;
            anchor->control_stream_id = stream->id;
            should_check_enqueue = 1;
        }
        pthread_mutex_unlock(&anchor->lock);
        if (should_check_enqueue) {
            anchor_maybe_enqueue_inbound(anchor);
        }
        break;
    }
    case QUIC_CONNECTION_EVENT_DATAGRAM_RECEIVED:
        anchor_push_payload(anchor, ANCHOR_EVENT_DATAGRAM, 0,
            event->DATAGRAM_RECEIVED.Buffer, 1, event->DATAGRAM_RECEIVED.Flags);
        break;
    case QUIC_CONNECTION_EVENT_DATAGRAM_SEND_STATE_CHANGED:
        if (event->DATAGRAM_SEND_STATE_CHANGED.State >= QUIC_DATAGRAM_SEND_LOST_DISCARDED) {
            free(event->DATAGRAM_SEND_STATE_CHANGED.ClientContext);
        }
        break;
    case QUIC_CONNECTION_EVENT_SHUTDOWN_COMPLETE: {
        pthread_mutex_lock(&anchor->lock);
        anchor->shutdown_finished = 1;
        int self_cleanup = (anchor->is_inbound && !anchor->enqueued_for_accept);
        pthread_cond_broadcast(&anchor->shutdown_complete);
        pthread_mutex_unlock(&anchor->lock);
        if (self_cleanup) {
            anchor_listener_t *listener = anchor->listener;
            if (listener != NULL) {
                pthread_mutex_lock(&listener->lock);
                anchor_unlink_in_flight_locked(listener, anchor);
                pthread_mutex_unlock(&listener->lock);
            }
            anchor->api->ConnectionClose(connection);
            anchor_event_t *ev = anchor->event_head;
            while (ev != NULL) {
                anchor_event_t *next = ev->next;
                free(ev->bytes);
                free(ev);
                ev = next;
            }
            anchor_stream_t *st = anchor->streams;
            while (st != NULL) {
                anchor_stream_t *next = st->next;
                if (st->handle != NULL) anchor->api->StreamClose(st->handle);
                free(st);
                st = next;
            }
            free(anchor->peer_cert_der);
            pthread_cond_destroy(&anchor->shutdown_complete);
            pthread_mutex_destroy(&anchor->lock);
            free(anchor);
            if (listener != NULL) {
                pthread_mutex_lock(&listener->lock);
                listener->in_flight--;
                listener->refcount--;
                pthread_cond_broadcast(&listener->cond);
                pthread_mutex_unlock(&listener->lock);
            }
        }
        break;
    }
    case QUIC_CONNECTION_EVENT_SHUTDOWN_INITIATED_BY_TRANSPORT:
        __android_log_print(ANDROID_LOG_ERROR, ANCHOR_LOG_TAG, "transport shutdown status=0x%08x error_code=%llu",
            (unsigned int)event->SHUTDOWN_INITIATED_BY_TRANSPORT.Status,
            (unsigned long long)event->SHUTDOWN_INITIATED_BY_TRANSPORT.ErrorCode);
        atomic_store(&anchor->close_code, event->SHUTDOWN_INITIATED_BY_TRANSPORT.ErrorCode);
        anchor_set_error(anchor, "QUIC transport shutdown", event->SHUTDOWN_INITIATED_BY_TRANSPORT.Status);
        break;
    case QUIC_CONNECTION_EVENT_SHUTDOWN_INITIATED_BY_PEER:
        __android_log_print(ANDROID_LOG_WARN, ANCHOR_LOG_TAG, "peer shutdown error_code=%llu",
            (unsigned long long)event->SHUTDOWN_INITIATED_BY_PEER.ErrorCode);
        atomic_store(&anchor->close_code, event->SHUTDOWN_INITIATED_BY_PEER.ErrorCode);
        anchor_raise(anchor, ANCHOR_EVENT_CLOSED);
        break;
    default:
        break;
    }
    return QUIC_STATUS_SUCCESS;
}

static QUIC_STATUS QUIC_API anchor_stream_callback(
    HQUIC stream_handle, void *context, QUIC_STREAM_EVENT *event) {
    anchor_stream_t *stream = context;
    anchor_connection_t *anchor = stream->owner;
    switch (event->Type) {
    case QUIC_STREAM_EVENT_START_COMPLETE:
        pthread_mutex_lock(&anchor->lock);
        stream->id = event->START_COMPLETE.ID;
        stream->start_status = event->START_COMPLETE.Status;
        stream->started = 1;
        pthread_cond_broadcast(&anchor->shutdown_complete);
        pthread_mutex_unlock(&anchor->lock);
        break;
    case QUIC_STREAM_EVENT_RECEIVE:
        anchor_push_payload(anchor, ANCHOR_EVENT_STREAM_DATA, stream->id,
            event->RECEIVE.Buffers, event->RECEIVE.BufferCount, event->RECEIVE.Flags);
        // Returning SUCCESS consumes the receive buffers. Calling
        // StreamReceiveComplete as well would acknowledge the same bytes a
        // second time and can stall subsequent data on this stream.
        break;
    case QUIC_STREAM_EVENT_SEND_COMPLETE:
        if (event->SEND_COMPLETE.ClientContext != NULL) {
            anchor_send_t *send = event->SEND_COMPLETE.ClientContext;
            uint32_t length = send->buffer.Length;
            free(send);
            anchor_sent(anchor, stream, length, 0);
        }
        break;
    case QUIC_STREAM_EVENT_SEND_SHUTDOWN_COMPLETE:
        anchor_report_sent(anchor, stream->id, event->SEND_SHUTDOWN_COMPLETE.Graceful);
        break;
    case QUIC_STREAM_EVENT_SHUTDOWN_COMPLETE:
        anchor_report_sent(anchor, stream->id, 0);
        // Off the list first: whoever finds it there may use its handle.
        pthread_mutex_lock(&anchor->lock);
        anchor_stream_t **cursor = &anchor->streams;
        while (*cursor != NULL && *cursor != stream) cursor = &(*cursor)->next;
        if (*cursor == stream) *cursor = stream->next;
        pthread_mutex_unlock(&anchor->lock);
        anchor->api->StreamClose(stream_handle);
        anchor_sent(anchor, stream, 0, 1);
        free(stream);
        break;
    default:
        break;
    }
    return QUIC_STATUS_SUCCESS;
}

static char *anchor_copy_java_string(JNIEnv *env, jstring value) {
    const char *chars = (*env)->GetStringUTFChars(env, value, NULL);
    if (chars == NULL) return NULL;
    char *copy = strdup(chars);
    (*env)->ReleaseStringUTFChars(env, value, chars);
    return copy;
}

static void anchor_throw_unsupported(JNIEnv *env, const char *message) {
    jclass exception = (*env)->FindClass(env, "java/lang/UnsupportedOperationException");
    if (exception != NULL) (*env)->ThrowNew(env, exception, message);
}

JNIEXPORT jstring JNICALL
Java_org_anchor_sdk_MsQuicRuntime_nativeLibraryVersion(JNIEnv *env, jclass clazz) {
    (void)clazz;
    const QUIC_API_TABLE *api = NULL;
    QUIC_STATUS status = MsQuicOpen2(&api);
    if (QUIC_FAILED(status) || api == NULL) return (*env)->NewStringUTF(env, "MsQuicOpen2 failed");

    uint32_t version[4] = {0};
    uint32_t version_length = sizeof(version);
    status = api->GetParam(NULL, QUIC_PARAM_GLOBAL_LIBRARY_VERSION, &version_length, version);
    MsQuicClose(api);
    if (QUIC_FAILED(status) || version_length != sizeof(version)) return (*env)->NewStringUTF(env, "MsQuic version query failed");

    char result[32];
    snprintf(result, sizeof(result), "%u.%u.%u.%u", version[0], version[1], version[2], version[3]);
    return (*env)->NewStringUTF(env, result);
}

JNIEXPORT jlong JNICALL
Java_org_anchor_sdk_MsQuicTransport_nativeCreate(
    JNIEnv *env, jobject instance, jstring host, jint port, jstring server_name,
    jbyteArray expected_fingerprint, jstring certificate_path, jstring private_key_path,
    jstring trusted_certificate_path, jboolean pairing_bootstrap, jint interface_index) {
    (void)instance;
    if ((!pairing_bootstrap && (*env)->GetArrayLength(env, expected_fingerprint) != 32) ||
        (pairing_bootstrap && (*env)->GetArrayLength(env, expected_fingerprint) != 0)) return 0;

    anchor_connection_t *anchor = NULL;
    QUIC_STATUS status = QUIC_STATUS_SUCCESS;
    const char *failed_step = "argument conversion";
    char *native_host = anchor_copy_java_string(env, host);

    char *native_server_name = anchor_copy_java_string(env, server_name);
    char *native_certificate_path = anchor_copy_java_string(env, certificate_path);
    char *native_private_key_path = anchor_copy_java_string(env, private_key_path);
    char *native_trusted_certificate_path = anchor_copy_java_string(env, trusted_certificate_path);
    if (native_host == NULL || native_server_name == NULL || native_certificate_path == NULL ||
        native_private_key_path == NULL || native_trusted_certificate_path == NULL) goto error;

    anchor = calloc(1, sizeof(*anchor));
    if (anchor == NULL) goto error;
    if (pthread_mutex_init(&anchor->lock, NULL) != 0) {
        free(anchor);
        anchor = NULL;
        goto error;
    }
    if (pthread_cond_init(&anchor->shutdown_complete, NULL) != 0) {
        pthread_mutex_destroy(&anchor->lock);
        free(anchor);
        anchor = NULL;
        goto error;
    }
    failed_step = "MsQuicOpen2";
    status = MsQuicOpen2(&anchor->api);
    if (QUIC_FAILED(status)) goto error;

    QUIC_REGISTRATION_CONFIG registration_config = {"anchor-sdk", QUIC_EXECUTION_PROFILE_LOW_LATENCY};
    failed_step = "RegistrationOpen";
    if (QUIC_FAILED(status = anchor->api->RegistrationOpen(&registration_config, &anchor->registration))) goto error;

    uint8_t alpn_bytes[] = ANCHOR_ALPN;
    QUIC_BUFFER alpn = {sizeof(ANCHOR_ALPN) - 1, alpn_bytes};
    QUIC_SETTINGS settings = {0};
    // Match the Rust/Quinn adapter: an idle control session is valid, so use
    // periodic QUIC keepalives instead of allowing the default short timeout
    // to tear down a healthy paired connection.
    settings.IdleTimeoutMs = 120000;
    settings.IsSet.IdleTimeoutMs = TRUE;
    // Its own buffer reports data as sent while it still waits, which hides it from the send limits.
    settings.SendBufferingEnabled = FALSE;
    settings.IsSet.SendBufferingEnabled = TRUE;
    settings.KeepAliveIntervalMs = 10000;
    settings.IsSet.KeepAliveIntervalMs = TRUE;
    settings.DatagramReceiveEnabled = TRUE;
    settings.IsSet.DatagramReceiveEnabled = TRUE;
    settings.PeerBidiStreamCount = 16;
    settings.IsSet.PeerBidiStreamCount = TRUE;
    settings.StreamRecvWindowBidiLocalDefault = ANCHOR_STREAM_RECEIVE_WINDOW;
    settings.IsSet.StreamRecvWindowBidiLocalDefault = TRUE;
    settings.StreamRecvWindowBidiRemoteDefault = ANCHOR_STREAM_RECEIVE_WINDOW;
    settings.IsSet.StreamRecvWindowBidiRemoteDefault = TRUE;
    settings.MaxAckDelayMs = ANCHOR_MAX_ACK_DELAY_MS;
    settings.IsSet.MaxAckDelayMs = TRUE;
    failed_step = "ConfigurationOpen";
    if (QUIC_FAILED(status = anchor->api->ConfigurationOpen(
            anchor->registration, &alpn, 1, &settings, sizeof(settings), NULL, &anchor->configuration))) goto error;

    QUIC_CERTIFICATE_FILE certificate = {native_private_key_path, native_certificate_path};
    QUIC_CREDENTIAL_CONFIG credentials = {0};
    credentials.Type = QUIC_CREDENTIAL_TYPE_CERTIFICATE_FILE;
    credentials.Flags = QUIC_CREDENTIAL_FLAG_CLIENT;
    if (pairing_bootstrap) {
        // Direct-address enrollment is deliberately the sole exception to
        // certificate pinning. The Kotlin pairing API exposes no capability
        // or normal-session surface on this connection; a desktop approval
        // returns the pin used by every subsequent connection. The certificate
        // is reported, as the pairing number is made from it.
        credentials.Flags |= QUIC_CREDENTIAL_FLAG_NO_CERTIFICATE_VALIDATION |
            QUIC_CREDENTIAL_FLAG_INDICATE_CERTIFICATE_RECEIVED |
            QUIC_CREDENTIAL_FLAG_USE_PORTABLE_CERTIFICATES;
    } else {
        credentials.Flags |= QUIC_CREDENTIAL_FLAG_USE_TLS_BUILTIN_CERTIFICATE_VALIDATION |
            QUIC_CREDENTIAL_FLAG_SET_CA_CERTIFICATE_FILE;
    }
    credentials.CertificateFile = &certificate;
    credentials.CaCertificateFile = pairing_bootstrap ? NULL : native_trusted_certificate_path;
    failed_step = "ConfigurationLoadCredential";
    if (QUIC_FAILED(status = anchor->api->ConfigurationLoadCredential(anchor->configuration, &credentials))) goto error;
    failed_step = "ConnectionOpen";
    if (QUIC_FAILED(status = anchor->api->ConnectionOpen(
            anchor->registration, anchor_connection_callback, anchor, &anchor->connection))) goto error;

    char port_string[6];
    snprintf(port_string, sizeof(port_string), "%d", port);
    struct addrinfo hints = {0};
    hints.ai_socktype = SOCK_DGRAM;
    hints.ai_family = AF_UNSPEC;
    struct addrinfo *resolved = NULL;
    failed_step = "getaddrinfo";
    int address_status = getaddrinfo(native_host, port_string, &hints, &resolved);
    if (address_status != 0 || resolved == NULL ||
        resolved->ai_addrlen > sizeof(QUIC_ADDR)) {
        __android_log_print(ANDROID_LOG_ERROR, ANCHOR_LOG_TAG,
            "nativeCreate getaddrinfo failed: host=%s port=%s gai=%d (%s)",
            native_host, port_string, address_status,
            address_status == 0 ? "no address" : gai_strerror(address_status));
        if (resolved != NULL) freeaddrinfo(resolved);
        goto error;
    }
    QUIC_ADDR remote_address = {0};
    memcpy(&remote_address, resolved->ai_addr, resolved->ai_addrlen);
    freeaddrinfo(resolved);
    failed_step = "SetParam(remote address)";
    if (QUIC_FAILED(status = anchor->api->SetParam(
            anchor->connection, QUIC_PARAM_CONN_REMOTE_ADDRESS, sizeof(remote_address), &remote_address))) goto error;
    if (interface_index > 0) {
        uint32_t local_interface = (uint32_t)interface_index;
        failed_step = "SetParam(local interface)";
        if (QUIC_FAILED(status = anchor->api->SetParam(
                anchor->connection, QUIC_PARAM_CONN_LOCAL_INTERFACE,
                sizeof(local_interface), &local_interface))) goto error;
    }
    failed_step = "ConnectionStart";
    if (QUIC_FAILED(status = anchor->api->ConnectionStart(
            anchor->connection, anchor->configuration, QUIC_ADDRESS_FAMILY_UNSPEC,
            native_server_name, (uint16_t)port))) goto error;

    free(native_host);
    free(native_server_name);
    free(native_certificate_path);
    free(native_private_key_path);
    free(native_trusted_certificate_path);
    return (jlong)(uintptr_t)anchor;

error:
    __android_log_print(ANDROID_LOG_ERROR, ANCHOR_LOG_TAG,
        "nativeCreate failed at %s: status=0x%08x host=%s port=%d server_name=%s",
        failed_step, (unsigned int)status,
        native_host != NULL ? native_host : "<null>", (int)port,
        native_server_name != NULL ? native_server_name : "<null>");
    free(native_host);
    free(native_server_name);
    free(native_certificate_path);
    free(native_private_key_path);
    free(native_trusted_certificate_path);
    if (anchor != NULL) {
        if (anchor->connection != NULL) {
            anchor->api->ConnectionShutdown(anchor->connection, QUIC_CONNECTION_SHUTDOWN_FLAG_SILENT, 0);
            anchor_wait_for_shutdown(anchor);
            anchor->api->ConnectionClose(anchor->connection);
        }
        if (anchor->configuration != NULL) anchor->api->ConfigurationClose(anchor->configuration);
        if (anchor->registration != NULL) anchor->api->RegistrationClose(anchor->registration);
        if (anchor->api != NULL) MsQuicClose(anchor->api);
        pthread_cond_destroy(&anchor->shutdown_complete);
        pthread_mutex_destroy(&anchor->lock);
        free(anchor);
    }
    return 0;
}

JNIEXPORT void JNICALL
Java_org_anchor_sdk_MsQuicTransport_nativeSetWaker(JNIEnv *env, jobject instance, jlong handle) {
    anchor_connection_t *anchor = (anchor_connection_t *)(uintptr_t)handle;
    jclass type = (*env)->GetObjectClass(env, instance);
    anchor_wake_method = (*env)->GetMethodID(env, type, "onNativeEvents", "()V");
    if (anchor_wake_method == NULL) return;
    anchor_send_room_method = (*env)->GetMethodID(env, type, "onSendRoom", "()V");
    if (anchor_send_room_method == NULL) return;
    anchor_stream_sent_method = (*env)->GetMethodID(env, type, "onStreamSent", "(JZ)V");
    if (anchor_stream_sent_method == NULL) return;
    jobject waker = (*env)->NewGlobalRef(env, instance);
    pthread_mutex_lock(&anchor->lock);
    anchor->waker = waker;
    pthread_mutex_unlock(&anchor->lock);
}

/*
 * Takes the next event, along with the ones right behind it when they continue
 * the same stream. Nothing changes order, and nothing follows a stream's end.
 */
static anchor_event_t *anchor_take_events(anchor_connection_t *anchor, uint64_t *count, uint64_t *length) {
    *count = 0;
    *length = 0;
    pthread_mutex_lock(&anchor->lock);
    anchor_event_t *first = anchor->event_head;
    anchor_event_t *last = NULL;
    for (anchor_event_t *event = first; event != NULL; event = event->next) {
        if (last != NULL && (event->kind != ANCHOR_EVENT_STREAM_DATA || last->kind != ANCHOR_EVENT_STREAM_DATA ||
                event->stream_id != first->stream_id || last->finished ||
                *length + event->length > ANCHOR_MAX_JOINED_BYTES)) break;
        *length += event->length;
        (*count)++;
        last = event;
    }
    if (last != NULL) {
        anchor->event_head = last->next;
        if (anchor->event_head == NULL) anchor->event_tail = NULL;
        last->next = NULL;
        anchor->queued_event_count -= *count;
        anchor->queued_event_bytes -= *length;
        anchor->dequeued_event_count += *count;
        anchor->dequeued_event_bytes += *length;
    }
    pthread_mutex_unlock(&anchor->lock);
    return first;
}

static void anchor_free_events(anchor_event_t *event) {
    while (event != NULL) {
        anchor_event_t *next = event->next;
        free(event->bytes);
        free(event);
        event = next;
    }
}

JNIEXPORT jobject JNICALL
Java_org_anchor_sdk_MsQuicTransport_nativePoll(JNIEnv *env, jobject instance, jlong handle) {
    (void)instance;
    anchor_connection_t *anchor = (anchor_connection_t *)(uintptr_t)handle;
    jmethodID list_add = anchor_list_add;
    jobject events = (*env)->NewObject(env, anchor_list_class, anchor_list_constructor);
    if (events == NULL) return NULL;
    // Before draining, so anything that arrives meanwhile wakes Kotlin again.
    atomic_store(&anchor->woken, 0);
    uint32_t pending = atomic_exchange(&anchor->pending_events, 0);
    uint64_t poll_events = 0;
    uint64_t poll_bytes = 0;
    pthread_mutex_lock(&anchor->lock);
    anchor->poll_count++;
    pthread_mutex_unlock(&anchor->lock);
    if (pending & ANCHOR_EVENT_CONNECTED) {
        jclass connected = (*env)->FindClass(env, "org/anchor/sdk/QuicEvent$Connected");
        jfieldID singleton = (*env)->GetStaticFieldID(env, connected, "INSTANCE", "Lorg/anchor/sdk/QuicEvent$Connected;");
        (*env)->CallBooleanMethod(env, events, list_add, (*env)->GetStaticObjectField(env, connected, singleton));
    }
    if (pending & ANCHOR_EVENT_FAILED) {
        jclass failed = (*env)->FindClass(env, "org/anchor/sdk/QuicEvent$Failed");
        jmethodID constructor = (*env)->GetMethodID(env, failed, "<init>", "(Ljava/lang/String;)V");
        jobject event = (*env)->NewObject(env, failed, constructor, (*env)->NewStringUTF(env, anchor->error));
        (*env)->CallBooleanMethod(env, events, list_add, event);
    }
    for (;;) {
        uint64_t count = 0;
        uint64_t length = 0;
        anchor_event_t *taken = anchor_take_events(anchor, &count, &length);
        if (taken == NULL) break;
        poll_events += count;
        poll_bytes += length;

        jbyteArray bytes = (*env)->NewByteArray(env, (jsize)length);
        jobject java_event = NULL;
        if (bytes != NULL) {
            jsize offset = 0;
            int finished = 0;
            for (anchor_event_t *event = taken; event != NULL; event = event->next) {
                if (event->length != 0) {
                    (*env)->SetByteArrayRegion(env, bytes, offset, (jsize)event->length,
                        (const jbyte *)event->bytes);
                }
                offset += (jsize)event->length;
                finished = event->finished;
            }
            java_event = taken->kind == ANCHOR_EVENT_STREAM_DATA
                ? (*env)->NewObject(env, anchor_stream_data_class, anchor_stream_data_constructor,
                    (jlong)taken->stream_id, bytes, (jboolean)finished)
                : (*env)->NewObject(env, anchor_datagram_class, anchor_datagram_constructor, bytes);
        }
        anchor_free_events(taken);
        // Out of memory. The exception ends the session.
        if (java_event == NULL) return NULL;
        (*env)->CallBooleanMethod(env, events, list_add, java_event);
        (*env)->DeleteLocalRef(env, java_event);
        (*env)->DeleteLocalRef(env, bytes);
    }
    pthread_mutex_lock(&anchor->lock);
    anchor->poll_event_count += poll_events;
    anchor->poll_byte_count += poll_bytes;
    pthread_mutex_unlock(&anchor->lock);
    // Deliver queued stream/datagram payloads before the connection-close
    // notification. A peer may close immediately after its final payload.
    if (pending & ANCHOR_EVENT_CLOSED) {
        jclass closed = (*env)->FindClass(env, "org/anchor/sdk/QuicEvent$Closed");
        jmethodID constructor = (*env)->GetMethodID(env, closed, "<init>", "(JLjava/lang/String;)V");
        jobject event = (*env)->NewObject(env, closed, constructor,
            (jlong)atomic_load(&anchor->close_code), (*env)->NewStringUTF(env, "closed by peer"));
        (*env)->CallBooleanMethod(env, events, list_add, event);
    }
    return events;
}

/*
 * Return a stable, allocation-free snapshot of the JNI queue counters.  The
 * order is part of the private JNI ABI and is mirrored by QuicTransportMetrics
 * in Kotlin.  Snapshotting is deliberately separate from nativePoll: a
 * diagnostic reader may inspect the queue without draining reliable bytes.
 */
JNIEXPORT jlongArray JNICALL
Java_org_anchor_sdk_MsQuicTransport_nativeMetrics(JNIEnv *env, jobject instance, jlong handle) {
    (void)instance;
    anchor_connection_t *anchor = (anchor_connection_t *)(uintptr_t)handle;
    jlongArray result = (*env)->NewLongArray(env, 11);
    if (result == NULL || anchor == NULL) return result;
    jlong values[11];
    pthread_mutex_lock(&anchor->lock);
    values[0] = (jlong)anchor->queued_event_count;
    values[1] = (jlong)anchor->queued_event_bytes;
    values[2] = (jlong)anchor->queued_event_high_water_count;
    values[3] = (jlong)anchor->queued_event_high_water_bytes;
    values[4] = (jlong)anchor->enqueued_event_count;
    values[5] = (jlong)anchor->enqueued_event_bytes;
    values[6] = (jlong)anchor->dequeued_event_count;
    values[7] = (jlong)anchor->dequeued_event_bytes;
    values[8] = (jlong)anchor->poll_count;
    values[9] = (jlong)anchor->poll_event_count;
    values[10] = (jlong)anchor->poll_byte_count;
    pthread_mutex_unlock(&anchor->lock);
    (*env)->SetLongArrayRegion(env, result, 0, 11, values);
    return result;
}

static anchor_stream_t *anchor_find_stream_locked(anchor_connection_t *anchor, uint64_t id) {
    anchor_stream_t *stream = anchor->streams;
    while (stream != NULL && stream->id != id) stream = stream->next;
    return stream;
}

JNIEXPORT jlong JNICALL
Java_org_anchor_sdk_MsQuicTransport_nativeOpenBidirectionalStream(
    JNIEnv *env, jobject instance, jlong handle, jboolean file) {
    (void)instance;
    anchor_connection_t *anchor = (anchor_connection_t *)(uintptr_t)handle;
    if (anchor == NULL) return 0;
    anchor_stream_t *stream = calloc(1, sizeof(*stream));
    if (stream == NULL) {
        anchor_throw_unsupported(env, "could not allocate MsQuic stream");
        return 0;
    }
    stream->owner = anchor;
    QUIC_STATUS status = anchor->api->StreamOpen(anchor->connection,
        QUIC_STREAM_OPEN_FLAG_NONE, (void *)anchor_stream_callback, stream, &stream->handle);
    if (QUIC_FAILED(status)) {
        free(stream);
        anchor_throw_unsupported(env, "MsQuic could not open a bidirectional stream");
        return 0;
    }
    if (file) {
        uint16_t priority = ANCHOR_FILE_STREAM_PRIORITY;
        (void)anchor->api->SetParam(stream->handle, QUIC_PARAM_STREAM_PRIORITY, sizeof(priority), &priority);
    }
    pthread_mutex_lock(&anchor->lock);
    stream->next = anchor->streams;
    anchor->streams = stream;
    pthread_mutex_unlock(&anchor->lock);
    status = anchor->api->StreamStart(stream->handle, QUIC_STREAM_START_FLAG_IMMEDIATE);
    if (QUIC_FAILED(status)) {
        anchor->api->StreamShutdown(stream->handle, QUIC_STREAM_SHUTDOWN_FLAG_ABORT, 0);
        anchor_throw_unsupported(env, "MsQuic could not start a bidirectional stream");
        return 0;
    }
    pthread_mutex_lock(&anchor->lock);
    if (!stream->started) {
        struct timespec deadline;
        clock_gettime(CLOCK_REALTIME, &deadline);
        deadline.tv_sec += 2;
        while (!stream->started) {
            int wait_status = pthread_cond_timedwait(&anchor->shutdown_complete, &anchor->lock, &deadline);
            if (wait_status != 0) break;
        }
    }
    int started = stream->started;
    uint64_t stream_id = stream->id;
    QUIC_STATUS start_status = stream->start_status;
    pthread_mutex_unlock(&anchor->lock);
    if (!started || QUIC_FAILED(start_status)) {
        anchor->api->StreamShutdown(stream->handle, QUIC_STREAM_SHUTDOWN_FLAG_ABORT, 0);
        anchor_throw_unsupported(env, "MsQuic stream start did not complete");
        return 0;
    }
    return (jlong)stream_id;
}

JNIEXPORT void JNICALL
Java_org_anchor_sdk_MsQuicTransport_nativeSendStream(
    JNIEnv *env, jobject instance, jlong handle, jlong stream_id, jbyteArray bytes, jboolean finish) {
    (void)instance;
    anchor_connection_t *anchor = (anchor_connection_t *)(uintptr_t)handle;
    anchor_stream_t *stream = NULL;
    if (anchor != NULL) {
        pthread_mutex_lock(&anchor->lock);
        stream = anchor_find_stream_locked(anchor, (uint64_t)stream_id);
        pthread_mutex_unlock(&anchor->lock);
    }
    if (stream == NULL) {
        anchor_throw_unsupported(env, "unknown MsQuic stream ID");
        return;
    }
    jsize length = (*env)->GetArrayLength(env, bytes);
    anchor_send_t *send = NULL;
    if (length != 0) {
        send = malloc(sizeof(*send) + (size_t)length);
        if (send == NULL) {
            anchor_throw_unsupported(env, "could not allocate MsQuic stream send buffer");
            return;
        }
        send->buffer.Length = (uint32_t)length;
        send->buffer.Buffer = send->bytes;
        (*env)->GetByteArrayRegion(env, bytes, 0, length, (jbyte *)send->bytes);
    }
    QUIC_SEND_FLAGS flags = QUIC_SEND_FLAG_NONE;
    if (finish) flags |= QUIC_SEND_FLAG_FIN;
    // Keep the stream entry alive through StreamSend. Shutdown callbacks may
    // unlink and free it as soon as the connection is closing.
    pthread_mutex_lock(&anchor->lock);
    stream = anchor_find_stream_locked(anchor, (uint64_t)stream_id);
    if (stream == NULL) {
        pthread_mutex_unlock(&anchor->lock);
        free(send);
        anchor_throw_unsupported(env, "unknown MsQuic stream ID");
        return;
    }
    QUIC_STATUS status = anchor->api->StreamSend(stream->handle,
        send == NULL ? NULL : &send->buffer, send == NULL ? 0 : 1, flags, send);
    if (QUIC_SUCCEEDED(status)) {
        stream->unsent_bytes += (uint64_t)length;
        anchor->unsent_bytes += (uint64_t)length;
    }
    pthread_mutex_unlock(&anchor->lock);
    if (QUIC_FAILED(status)) {
        free(send);
        anchor_throw_unsupported(env, "MsQuic stream send failed");
    }
}

/* The certificate the peer proved it has the key for, or NULL before it has. */
JNIEXPORT jbyteArray JNICALL
Java_org_anchor_sdk_MsQuicTransport_nativePeerCertificate(JNIEnv *env, jobject instance, jlong handle) {
    (void)instance;
    anchor_connection_t *anchor = (anchor_connection_t *)(uintptr_t)handle;
    jbyteArray certificate = NULL;
    pthread_mutex_lock(&anchor->lock);
    if (anchor->peer_cert_der != NULL) {
        certificate = (*env)->NewByteArray(env, (jsize)anchor->peer_cert_der_len);
        if (certificate != NULL) {
            (*env)->SetByteArrayRegion(env, certificate, 0, (jsize)anchor->peer_cert_der_len,
                (const jbyte *)anchor->peer_cert_der);
        }
    }
    pthread_mutex_unlock(&anchor->lock);
    return certificate;
}

/*
 * Whether a file may queue more. If not, the next room is announced with
 * onSendRoom. A stream that's gone has room, so that its next send fails.
 */
JNIEXPORT jboolean JNICALL
Java_org_anchor_sdk_MsQuicTransport_nativeHasSendRoom(JNIEnv *env, jobject instance, jlong handle, jlong stream_id) {
    (void)env; (void)instance;
    anchor_connection_t *anchor = (anchor_connection_t *)(uintptr_t)handle;
    pthread_mutex_lock(&anchor->lock);
    anchor_stream_t *stream = anchor_find_stream_locked(anchor, (uint64_t)stream_id);
    int room = stream == NULL || (stream->unsent_bytes < ANCHOR_STREAM_SEND_LIMIT &&
        anchor->unsent_bytes < ANCHOR_TOTAL_SEND_LIMIT);
    if (!room) anchor->sender_waiting = 1;
    pthread_mutex_unlock(&anchor->lock);
    return room ? JNI_TRUE : JNI_FALSE;
}

/* Drops what the stream still holds and tells the peer it won't be finished. */
JNIEXPORT void JNICALL
Java_org_anchor_sdk_MsQuicTransport_nativeAbortStream(JNIEnv *env, jobject instance, jlong handle, jlong stream_id) {
    (void)env; (void)instance;
    anchor_connection_t *anchor = (anchor_connection_t *)(uintptr_t)handle;
    pthread_mutex_lock(&anchor->lock);
    anchor_stream_t *stream = anchor_find_stream_locked(anchor, (uint64_t)stream_id);
    if (stream != NULL) {
        anchor->api->StreamShutdown(stream->handle, QUIC_STREAM_SHUTDOWN_FLAG_ABORT, 0);
    }
    pthread_mutex_unlock(&anchor->lock);
}

JNIEXPORT void JNICALL
Java_org_anchor_sdk_MsQuicTransport_nativeSendDatagram(
    JNIEnv *env, jobject instance, jlong handle, jbyteArray bytes) {
    (void)instance;
    anchor_connection_t *anchor = (anchor_connection_t *)(uintptr_t)handle;
    if (anchor == NULL) return;
    jsize length = (*env)->GetArrayLength(env, bytes);
    anchor_send_t *send = malloc(sizeof(*send) + (size_t)length);
    if (send == NULL) {
        anchor_throw_unsupported(env, "could not allocate MsQuic datagram buffer");
        return;
    }
    send->buffer.Length = (uint32_t)length;
    send->buffer.Buffer = send->bytes;
    (*env)->GetByteArrayRegion(env, bytes, 0, length, (jbyte *)send->bytes);
    QUIC_STATUS status = anchor->api->DatagramSend(anchor->connection, &send->buffer, 1,
        QUIC_SEND_FLAG_NONE, send);
    if (QUIC_FAILED(status)) {
        free(send);
        anchor_throw_unsupported(env, "MsQuic datagram send failed");
    }
}

static void anchor_connection_close_and_free(anchor_connection_t *anchor, QUIC_CONNECTION_SHUTDOWN_FLAGS flags) {
    if (anchor == NULL) return;
    if (anchor->connection != NULL) {
        anchor->api->ConnectionShutdown(anchor->connection, flags, 0);
        anchor_wait_for_shutdown(anchor);
        anchor->api->ConnectionClose(anchor->connection);
    }
    pthread_mutex_lock(&anchor->lock);
    anchor_event_t *event = anchor->event_head;
    anchor->event_head = NULL;
    anchor->event_tail = NULL;
    anchor_stream_t *stream = anchor->streams;
    anchor->streams = NULL;
    pthread_mutex_unlock(&anchor->lock);
    while (event != NULL) {
        anchor_event_t *next = event->next;
        free(event->bytes);
        free(event);
        event = next;
    }
    while (stream != NULL) {
        anchor_stream_t *next = stream->next;
        if (stream->handle != NULL) anchor->api->StreamClose(stream->handle);
        free(stream);
        stream = next;
    }
    free(anchor->peer_cert_der);
    anchor_drop_waker(anchor->waker);
    anchor_listener_t *listener = anchor->listener;
    if (listener == NULL) {
        if (anchor->configuration != NULL) anchor->api->ConfigurationClose(anchor->configuration);
        if (anchor->registration != NULL) anchor->api->RegistrationClose(anchor->registration);
        if (anchor->api != NULL) MsQuicClose(anchor->api);
    }
    pthread_cond_destroy(&anchor->shutdown_complete);
    pthread_mutex_destroy(&anchor->lock);
    free(anchor);
    if (listener != NULL) {
        anchor_listener_release(listener);
    }
}

static void *anchor_notify_and_free(void *anchor) {
    anchor_connection_close_and_free(anchor, QUIC_CONNECTION_SHUTDOWN_FLAG_NONE);
    return NULL;
}

JNIEXPORT void JNICALL
Java_org_anchor_sdk_MsQuicTransport_nativeClose(JNIEnv *env, jobject instance, jlong handle, jboolean notify) {
    (void)env; (void)instance;
    anchor_connection_t *anchor = (anchor_connection_t *)(uintptr_t)handle;
    // Telling the peer waits for its answer, so that happens on its own thread.
    pthread_t thread;
    if (notify && pthread_create(&thread, NULL, anchor_notify_and_free, anchor) == 0) {
        pthread_detach(thread);
        return;
    }
    anchor_connection_close_and_free(anchor, QUIC_CONNECTION_SHUTDOWN_FLAG_SILENT);
}

static QUIC_STATUS QUIC_API anchor_listener_callback(
    HQUIC listener_handle, void *context, QUIC_LISTENER_EVENT *event) {
    (void)listener_handle;
    anchor_listener_t *listener = context;
    switch (event->Type) {
    case QUIC_LISTENER_EVENT_NEW_CONNECTION: {
        pthread_mutex_lock(&listener->lock);
        if (listener->closed) {
            pthread_mutex_unlock(&listener->lock);
            return QUIC_STATUS_CONNECTION_REFUSED;
        }
        pthread_mutex_unlock(&listener->lock);

        anchor_connection_t *conn = calloc(1, sizeof(*conn));
        if (conn == NULL) return QUIC_STATUS_OUT_OF_MEMORY;
        if (pthread_mutex_init(&conn->lock, NULL) != 0) {
            free(conn);
            return QUIC_STATUS_OUT_OF_MEMORY;
        }
        if (pthread_cond_init(&conn->shutdown_complete, NULL) != 0) {
            pthread_mutex_destroy(&conn->lock);
            free(conn);
            return QUIC_STATUS_OUT_OF_MEMORY;
        }
        conn->api = listener->api;
        conn->connection = event->NEW_CONNECTION.Connection;
        conn->listener = listener;
        conn->is_inbound = 1;
        conn->control_stream_id = UINT64_MAX;

        pthread_mutex_lock(&listener->lock);
        if (listener->closed) {
            pthread_mutex_unlock(&listener->lock);
            pthread_cond_destroy(&conn->shutdown_complete);
            pthread_mutex_destroy(&conn->lock);
            free(conn);
            return QUIC_STATUS_CONNECTION_REFUSED;
        }
        listener->refcount++;
        listener->in_flight++;
        conn->in_flight_next = listener->in_flight_head;
        listener->in_flight_head = conn;
        pthread_mutex_unlock(&listener->lock);

        listener->api->SetCallbackHandler(conn->connection, (void *)anchor_connection_callback, conn);
        QUIC_STATUS status = listener->api->ConnectionSetConfiguration(conn->connection, listener->configuration);
        if (QUIC_FAILED(status)) {
            __android_log_print(ANDROID_LOG_ERROR, ANCHOR_LOG_TAG,
                "listener ConnectionSetConfiguration failed: status=0x%08x", (unsigned int)status);
            pthread_mutex_lock(&listener->lock);
            anchor_unlink_in_flight_locked(listener, conn);
            listener->in_flight--;
            listener->refcount--;
            pthread_cond_broadcast(&listener->cond);
            pthread_mutex_unlock(&listener->lock);
            pthread_cond_destroy(&conn->shutdown_complete);
            pthread_mutex_destroy(&conn->lock);
            free(conn);
            return status;
        }
        return QUIC_STATUS_SUCCESS;
    }
    case QUIC_LISTENER_EVENT_STOP_COMPLETE:
        pthread_mutex_lock(&listener->lock);
        listener->stop_finished = 1;
        pthread_cond_broadcast(&listener->cond);
        pthread_mutex_unlock(&listener->lock);
        return QUIC_STATUS_SUCCESS;
    default:
        return QUIC_STATUS_SUCCESS;
    }
}

JNIEXPORT jlong JNICALL
Java_org_anchor_sdk_MsQuicListener_nativeCreate(
    JNIEnv *env, jobject instance, jstring bind_host, jint port,
    jstring certificate_path, jstring private_key_path) {
    (void)instance;
    anchor_listener_t *listener = NULL;
    QUIC_STATUS status = QUIC_STATUS_SUCCESS;
    const char *failed_step = "argument conversion";
    char *native_bind_host = anchor_copy_java_string(env, bind_host);
    char *native_certificate_path = anchor_copy_java_string(env, certificate_path);
    char *native_private_key_path = anchor_copy_java_string(env, private_key_path);
    if (native_bind_host == NULL || native_certificate_path == NULL ||
        native_private_key_path == NULL) goto error;

    listener = calloc(1, sizeof(*listener));
    if (listener == NULL) goto error;
    if (pthread_mutex_init(&listener->lock, NULL) != 0) {
        free(listener);
        listener = NULL;
        goto error;
    }
    if (pthread_cond_init(&listener->cond, NULL) != 0) {
        pthread_mutex_destroy(&listener->lock);
        free(listener);
        listener = NULL;
        goto error;
    }
    listener->refcount = 1;

    failed_step = "MsQuicOpen2";
    status = MsQuicOpen2(&listener->api);
    if (QUIC_FAILED(status)) goto error;

    QUIC_REGISTRATION_CONFIG registration_config = {
        "anchor-sdk-listener", QUIC_EXECUTION_PROFILE_LOW_LATENCY
    };
    failed_step = "RegistrationOpen";
    if (QUIC_FAILED(status = listener->api->RegistrationOpen(
            &registration_config, &listener->registration))) goto error;

    uint8_t alpn_bytes[] = ANCHOR_ALPN;
    QUIC_BUFFER alpn = {sizeof(ANCHOR_ALPN) - 1, alpn_bytes};
    QUIC_SETTINGS settings = {0};
    settings.IdleTimeoutMs = 120000;
    settings.IsSet.IdleTimeoutMs = TRUE;
    // Its own buffer reports data as sent while it still waits, which hides it from the send limits.
    settings.SendBufferingEnabled = FALSE;
    settings.IsSet.SendBufferingEnabled = TRUE;
    settings.KeepAliveIntervalMs = 10000;
    settings.IsSet.KeepAliveIntervalMs = TRUE;
    settings.DatagramReceiveEnabled = TRUE;
    settings.IsSet.DatagramReceiveEnabled = TRUE;
    settings.PeerBidiStreamCount = 16;
    settings.IsSet.PeerBidiStreamCount = TRUE;
    settings.StreamRecvWindowBidiLocalDefault = ANCHOR_STREAM_RECEIVE_WINDOW;
    settings.IsSet.StreamRecvWindowBidiLocalDefault = TRUE;
    settings.StreamRecvWindowBidiRemoteDefault = ANCHOR_STREAM_RECEIVE_WINDOW;
    settings.IsSet.StreamRecvWindowBidiRemoteDefault = TRUE;
    settings.MaxAckDelayMs = ANCHOR_MAX_ACK_DELAY_MS;
    settings.IsSet.MaxAckDelayMs = TRUE;
    settings.ServerResumptionLevel = QUIC_SERVER_NO_RESUME;
    settings.IsSet.ServerResumptionLevel = TRUE;

    failed_step = "ConfigurationOpen";
    if (QUIC_FAILED(status = listener->api->ConfigurationOpen(
            listener->registration, &alpn, 1, &settings, sizeof(settings),
            NULL, &listener->configuration))) goto error;

    QUIC_CERTIFICATE_FILE certificate = {native_private_key_path, native_certificate_path};
    QUIC_CREDENTIAL_CONFIG credentials = {0};
    credentials.Type = QUIC_CREDENTIAL_TYPE_CERTIFICATE_FILE;
    credentials.Flags = QUIC_CREDENTIAL_FLAG_REQUIRE_CLIENT_AUTHENTICATION |
        QUIC_CREDENTIAL_FLAG_NO_CERTIFICATE_VALIDATION |
        QUIC_CREDENTIAL_FLAG_INDICATE_CERTIFICATE_RECEIVED |
        QUIC_CREDENTIAL_FLAG_USE_PORTABLE_CERTIFICATES;
    credentials.CertificateFile = &certificate;

    failed_step = "ConfigurationLoadCredential";
    if (QUIC_FAILED(status = listener->api->ConfigurationLoadCredential(
            listener->configuration, &credentials))) goto error;

    failed_step = "ListenerOpen";
    if (QUIC_FAILED(status = listener->api->ListenerOpen(
            listener->registration, anchor_listener_callback, listener, &listener->listener))) goto error;

    QUIC_ADDR local_addr = {0};
    if (strcmp(native_bind_host, "0.0.0.0") == 0) {
        QuicAddrSetFamily(&local_addr, QUIC_ADDRESS_FAMILY_INET);
        QuicAddrSetPort(&local_addr, (uint16_t)port);
    } else if (strcmp(native_bind_host, "::") == 0 || native_bind_host[0] == '\0') {
        QuicAddrSetFamily(&local_addr, QUIC_ADDRESS_FAMILY_UNSPEC);
        QuicAddrSetPort(&local_addr, (uint16_t)port);
    } else {
        char port_string[6];
        snprintf(port_string, sizeof(port_string), "%d", (int)port);
        struct addrinfo hints = {0};
        hints.ai_socktype = SOCK_DGRAM;
        hints.ai_family = AF_UNSPEC;
        hints.ai_flags = AI_PASSIVE;
        struct addrinfo *resolved = NULL;
        failed_step = "getaddrinfo";
        int address_status = getaddrinfo(native_bind_host, port_string, &hints, &resolved);
        if (address_status != 0 || resolved == NULL || resolved->ai_addrlen > sizeof(QUIC_ADDR)) {
            if (resolved != NULL) freeaddrinfo(resolved);
            goto error;
        }
        memcpy(&local_addr, resolved->ai_addr, resolved->ai_addrlen);
        freeaddrinfo(resolved);
    }

    failed_step = "ListenerStart";
    if (QUIC_FAILED(status = listener->api->ListenerStart(
            listener->listener, &alpn, 1, &local_addr))) goto error;

    QUIC_ADDR bound_addr = {0};
    uint32_t bound_len = sizeof(bound_addr);
    if (QUIC_SUCCEEDED(listener->api->GetParam(
            listener->listener, QUIC_PARAM_LISTENER_LOCAL_ADDRESS, &bound_len, &bound_addr))) {
        listener->local_port = QuicAddrGetPort(&bound_addr);
    } else {
        listener->local_port = (uint16_t)port;
    }

    __android_log_print(ANDROID_LOG_INFO, ANCHOR_LOG_TAG,
        "MsQuicListener started on %s:%u", native_bind_host, (unsigned int)listener->local_port);

    free(native_bind_host);
    free(native_certificate_path);
    free(native_private_key_path);
    return (jlong)(uintptr_t)listener;

error:
    __android_log_print(ANDROID_LOG_ERROR, ANCHOR_LOG_TAG,
        "MsQuicListener nativeCreate failed at %s: status=0x%08x bind=%s port=%d",
        failed_step, (unsigned int)status,
        native_bind_host != NULL ? native_bind_host : "<null>", (int)port);
    free(native_bind_host);
    free(native_certificate_path);
    free(native_private_key_path);
    if (listener != NULL) {
        if (listener->listener != NULL) listener->api->ListenerClose(listener->listener);
        if (listener->configuration != NULL) listener->api->ConfigurationClose(listener->configuration);
        if (listener->registration != NULL) listener->api->RegistrationClose(listener->registration);
        if (listener->api != NULL) MsQuicClose(listener->api);
        pthread_cond_destroy(&listener->cond);
        pthread_mutex_destroy(&listener->lock);
        free(listener);
    }
    return 0;
}

JNIEXPORT jint JNICALL
Java_org_anchor_sdk_MsQuicListener_nativeLocalPort(JNIEnv *env, jobject instance, jlong handle) {
    (void)env; (void)instance;
    anchor_listener_t *listener = (anchor_listener_t *)(uintptr_t)handle;
    if (listener == NULL) return 0;
    return (jint)listener->local_port;
}

JNIEXPORT void JNICALL
Java_org_anchor_sdk_MsQuicListener_nativeSetWaker(JNIEnv *env, jobject instance, jlong handle) {
    anchor_listener_t *listener = (anchor_listener_t *)(uintptr_t)handle;
    jclass type = (*env)->GetObjectClass(env, instance);
    anchor_listener_wake_method = (*env)->GetMethodID(env, type, "onNativeEvents", "()V");
    if (anchor_listener_wake_method == NULL) return;
    jobject waker = (*env)->NewGlobalRef(env, instance);
    pthread_mutex_lock(&listener->lock);
    listener->waker = waker;
    pthread_mutex_unlock(&listener->lock);
}

JNIEXPORT jobject JNICALL
Java_org_anchor_sdk_MsQuicListener_nativePollAccepted(JNIEnv *env, jobject instance, jlong handle) {
    (void)instance;
    anchor_listener_t *listener = (anchor_listener_t *)(uintptr_t)handle;
    if (listener == NULL) return NULL;

    pthread_mutex_lock(&listener->lock);
    anchor_accepted_node_t *node = listener->accepted_head;
    if (node != NULL) {
        listener->accepted_head = node->next;
        if (listener->accepted_head == NULL) listener->accepted_tail = NULL;
    }
    pthread_mutex_unlock(&listener->lock);
    if (node == NULL) return NULL;

    anchor_connection_t *conn = node->conn;
    free(node);

    pthread_mutex_lock(&conn->lock);
    uint32_t cert_len = conn->peer_cert_der_len;
    uint8_t *cert_copy = NULL;
    if (cert_len > 0 && conn->peer_cert_der != NULL) {
        cert_copy = malloc(cert_len);
        if (cert_copy != NULL) {
            memcpy(cert_copy, conn->peer_cert_der, cert_len);
        } else {
            cert_len = 0;
        }
    }
    uint64_t control_stream_id = conn->control_stream_id;
    pthread_mutex_unlock(&conn->lock);

    jclass accepted_class = (*env)->FindClass(env, "org/anchor/sdk/MsQuicListener$NativeAccepted");
    if (accepted_class == NULL) {
        free(cert_copy);
        anchor_connection_close_and_free(conn, QUIC_CONNECTION_SHUTDOWN_FLAG_SILENT);
        return NULL;
    }
    jmethodID ctor = (*env)->GetMethodID(env, accepted_class, "<init>", "(J[BJ)V");
    if (ctor == NULL) {
        free(cert_copy);
        anchor_connection_close_and_free(conn, QUIC_CONNECTION_SHUTDOWN_FLAG_SILENT);
        return NULL;
    }
    jbyteArray cert_array = (*env)->NewByteArray(env, (jsize)cert_len);
    if (cert_array == NULL) {
        free(cert_copy);
        anchor_connection_close_and_free(conn, QUIC_CONNECTION_SHUTDOWN_FLAG_SILENT);
        return NULL;
    }
    if (cert_len > 0 && cert_copy != NULL) {
        (*env)->SetByteArrayRegion(env, cert_array, 0, (jsize)cert_len, (const jbyte *)cert_copy);
    }
    free(cert_copy);

    return (*env)->NewObject(env, accepted_class, ctor,
        (jlong)(uintptr_t)conn, cert_array, (jlong)control_stream_id);
}

JNIEXPORT void JNICALL
Java_org_anchor_sdk_MsQuicListener_nativeClose(JNIEnv *env, jobject instance, jlong handle) {
    (void)env; (void)instance;
    anchor_listener_t *listener = (anchor_listener_t *)(uintptr_t)handle;
    if (listener == NULL) return;

    pthread_mutex_lock(&listener->lock);
    listener->closed = 1;
    pthread_mutex_unlock(&listener->lock);

    if (listener->listener != NULL) {
        listener->api->ListenerStop(listener->listener);
        pthread_mutex_lock(&listener->lock);
        while (!listener->stop_finished) {
            (void)pthread_cond_wait(&listener->cond, &listener->lock);
        }
        pthread_mutex_unlock(&listener->lock);
        listener->api->ListenerClose(listener->listener);
        listener->listener = NULL;
    }

    pthread_mutex_lock(&listener->lock);
    anchor_accepted_node_t *accepted = listener->accepted_head;
    listener->accepted_head = NULL;
    listener->accepted_tail = NULL;
    // Shut down any in-flight handshakes so they complete quickly.
    for (anchor_connection_t *c = listener->in_flight_head; c != NULL; c = c->in_flight_next) {
        if (c->connection != NULL) {
            listener->api->ConnectionShutdown(c->connection, QUIC_CONNECTION_SHUTDOWN_FLAG_SILENT, 0);
        }
    }
    pthread_mutex_unlock(&listener->lock);

    while (accepted != NULL) {
        anchor_accepted_node_t *next = accepted->next;
        anchor_connection_close_and_free(accepted->conn, QUIC_CONNECTION_SHUTDOWN_FLAG_SILENT);
        free(accepted);
        accepted = next;
    }

    pthread_mutex_lock(&listener->lock);
    while (listener->in_flight > 0) {
        (void)pthread_cond_wait(&listener->cond, &listener->lock);
    }
    jobject waker = listener->waker;
    listener->waker = NULL;
    pthread_mutex_unlock(&listener->lock);
    anchor_drop_waker(waker);

    anchor_listener_release(listener);
}
