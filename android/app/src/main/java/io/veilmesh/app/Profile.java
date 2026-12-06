package io.veilmesh.app;

import android.content.Context;
import android.content.SharedPreferences;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Base64;
import java.nio.charset.StandardCharsets;
import java.security.KeyStore;
import java.security.SecureRandom;
import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;
import org.json.JSONObject;

final class Profile {
  private static final String ALIAS = "veilmesh.profile.1";

  private static SecretKey secret() throws Exception {
    KeyStore store = KeyStore.getInstance("AndroidKeyStore");
    store.load(null);
    if (store.containsAlias(ALIAS)) return (SecretKey) store.getKey(ALIAS, null);
    KeyGenerator gen = KeyGenerator.getInstance("AES", "AndroidKeyStore");
    gen.init(
        new KeyGenParameterSpec.Builder(
                ALIAS, KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .build());
    return gen.generateKey();
  }

  static String random(int size) {
    byte[] bytes = new byte[size];
    new SecureRandom().nextBytes(bytes);
    return Base64.encodeToString(bytes, Base64.URL_SAFE | Base64.NO_PADDING | Base64.NO_WRAP);
  }

  static synchronized JSONObject load(Context ctx) throws Exception {
    SharedPreferences p = ctx.getSharedPreferences("node", 0);
    String encrypted = p.getString("profile", null);
    if (encrypted == null) {
      JSONObject config = new JSONObject();
      config.put(
          "signal",
          new JSONObject()
              .put("url", "tls://broker.emqx.io:8883")
              .put("room", "mesh-" + random(6))
              .put("room_key", random(32))
              .put("keep_alive_secs", 45));
      config.put(
          "interface",
          new JSONObject()
              .put("address", "10.100.0.2/24")
              .put("mtu", 1280)
              .put("private_key", Native.value(Native.identity()))
              .put("sni", "")
              .put("keepalive_secs", 15)
              .put("linger_secs", 120)
              .put("listen_port", 0));
      save(ctx, config);
      return config;
    }
    String[] parts = encrypted.split("\\.", 2);
    Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
    cipher.init(
        Cipher.DECRYPT_MODE,
        secret(),
        new GCMParameterSpec(128, Base64.decode(parts[0], Base64.NO_WRAP)));
    return new JSONObject(
        new String(
            cipher.doFinal(Base64.decode(parts[1], Base64.NO_WRAP)), StandardCharsets.UTF_8));
  }

  static synchronized void save(Context ctx, JSONObject config) throws Exception {
    Native.toml(config);
    Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
    cipher.init(Cipher.ENCRYPT_MODE, secret());
    String text =
        Base64.encodeToString(cipher.getIV(), Base64.NO_WRAP)
            + "."
            + Base64.encodeToString(
                cipher.doFinal(config.toString().getBytes(StandardCharsets.UTF_8)), Base64.NO_WRAP);
    if (!ctx.getSharedPreferences("node", 0).edit().putString("profile", text).commit())
      throw new IllegalStateException("无法保存配置");
  }
}
