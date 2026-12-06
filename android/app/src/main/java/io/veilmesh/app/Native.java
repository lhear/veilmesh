package io.veilmesh.app;

import java.nio.charset.StandardCharsets;
import org.json.JSONObject;

final class Native {
  static {
    System.loadLibrary("veilmesh_jni");
  }

  static native byte[] identity();

  static native byte[] convert(byte[] text, boolean fromJson);

  static native long start(MeshService service, byte[] toml);

  static native byte[] status(long handle);

  static native void networkChanged(long handle);

  static native void stop(long handle);

  static Object value(byte[] data) throws Exception {
    if (data == null) throw new IllegalStateException("网络内核已停止");
    JSONObject envelope = new JSONObject(new String(data, StandardCharsets.UTF_8));
    if (envelope.has("error")) throw new IllegalArgumentException(envelope.getString("error"));
    return envelope.get("value");
  }

  static JSONObject parse(String toml) throws Exception {
    return (JSONObject) value(convert(toml.getBytes(StandardCharsets.UTF_8), false));
  }

  static String toml(JSONObject config) throws Exception {
    return (String) value(convert(config.toString().getBytes(StandardCharsets.UTF_8), true));
  }
}
