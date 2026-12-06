#include <jni.h>
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>
#include "veilmesh.h"

extern char *veilmesh_android_identity(void);
extern char *veilmesh_android_config(const char *, bool);
extern char *veilmesh_android_room(const char *, const char *);
extern char *veilmesh_android_status(const veilmesh_handle *);
extern void veilmesh_android_free(char *);

typedef struct {
    JavaVM *vm;
    jobject service;
    jmethodID establish;
    veilmesh_handle *mesh;
} Session;

static int32_t establish(uintptr_t context, const char *routes) {
    Session *s = (Session *)context;
    JNIEnv *env = NULL;
    bool attach = (*s->vm)->GetEnv(s->vm, (void **)&env, JNI_VERSION_1_6) == JNI_EDETACHED;
    if (attach && (*s->vm)->AttachCurrentThread(s->vm, &env, NULL) != JNI_OK) return -1;
    if (!env) return -1;
    jstring peers = (*env)->NewStringUTF(env, routes); // IP literals are ASCII.
    jint fd = peers ? (*env)->CallIntMethod(env, s->service, s->establish, peers) : -1;
    if ((*env)->ExceptionCheck(env)) { (*env)->ExceptionClear(env); fd = -1; }
    if (peers) (*env)->DeleteLocalRef(env, peers);
    if (attach) (*s->vm)->DetachCurrentThread(s->vm);
    return fd;
}
static char *read_bytes(JNIEnv *env, jbyteArray bytes) {
    jsize n = (*env)->GetArrayLength(env, bytes);
    char *raw = calloc((size_t)n+1, 1);
    if (!raw) return NULL;
    (*env)->GetByteArrayRegion(env, bytes, 0, n, (jbyte *)raw);
    return raw;
}
static jbyteArray reply(JNIEnv *env, char *text) {
    jsize n = (jsize)strlen(text);
    jbyteArray out = (*env)->NewByteArray(env, n);
    if(out) (*env)->SetByteArrayRegion(env, out, 0, n, (jbyte *)text);
    veilmesh_android_free(text);
    return out;
}
#define API(name) Java_io_veilmesh_app_Native_##name
JNIEXPORT jbyteArray JNICALL API(identity)(JNIEnv *env, jclass cls) {
    return reply(env, veilmesh_android_identity());
}
JNIEXPORT jbyteArray JNICALL API(convert)(JNIEnv *env,jclass cls,jbyteArray bytes,jboolean json) {
    char *raw=read_bytes(env,bytes);
    if(!raw) return NULL;
    char *out=veilmesh_android_config(raw,json);
    free(raw);
    return reply(env,out);
}
JNIEXPORT jbyteArray JNICALL API(room)(JNIEnv *env, jclass cls, jbyteArray profile, jbyteArray room) {
    char *local = read_bytes(env, profile);
    if (!local) return NULL;
    char *file = room ? read_bytes(env, room) : NULL;
    if (room && (!file || memchr(file, 0, (size_t)(*env)->GetArrayLength(env, room)))) {
        free(local);
        free(file);
        (*env)->ThrowNew(env, (*env)->FindClass(env, "java/lang/IllegalArgumentException"), "Invalid room file");
        return NULL;
    }
    char *out = veilmesh_android_room(local, file);
    free(local);
    free(file);
    return reply(env, out);
}
JNIEXPORT jlong JNICALL API(start)(JNIEnv *env,jclass cls,jobject service,jbyteArray bytes) {
    char error[512]="Native initialization failed";
    Session *s=calloc(1,sizeof(*s));
    char *raw=read_bytes(env,bytes);
    if(s && raw) {
        (*env)->GetJavaVM(env,&s->vm);
        s->service=(*env)->NewGlobalRef(env,service);
        s->establish=(*env)->GetMethodID(env,(*env)->GetObjectClass(env,service),"establish","(Ljava/lang/String;)I");
        if(s->service && s->establish) s->mesh=veilmesh_start(raw,establish,(uintptr_t)s,error,sizeof(error));
    }
    free(raw);
    if(s && s->mesh) return (jlong)(uintptr_t)s;
    if(s && s->service) (*env)->DeleteGlobalRef(env,s->service);
    free(s);
    if(!(*env)->ExceptionCheck(env)) (*env)->ThrowNew(env,(*env)->FindClass(env,"java/lang/IllegalStateException"),error);
    return 0;
}
JNIEXPORT jbyteArray JNICALL API(status)(JNIEnv *env,jclass cls,jlong handle) {
    Session *s=(Session *)(uintptr_t)handle;
    if(!veilmesh_running(s->mesh)) return NULL;
    return reply(env,veilmesh_android_status(s->mesh));
}
JNIEXPORT void JNICALL API(networkChanged)(JNIEnv *env,jclass cls,jlong handle) {
    Session *s=(Session *)(uintptr_t)handle;
    veilmesh_network_changed(s->mesh);
}
JNIEXPORT void JNICALL API(stop)(JNIEnv *env,jclass cls,jlong handle) {
    Session *s=(Session *)(uintptr_t)handle;
    char error[512];
    int result=veilmesh_stop(s->mesh,error,sizeof(error));
    (*env)->DeleteGlobalRef(env,s->service);
    free(s);
    if(result) (*env)->ThrowNew(env,(*env)->FindClass(env,"java/lang/IllegalStateException"),error);
}
