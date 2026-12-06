package io.veilmesh.app;

import java.util.HashMap;
import java.util.HashSet;
import java.util.Iterator;
import java.util.Map;
import java.util.Objects;
import java.util.Set;
import org.json.JSONException;
import org.json.JSONObject;

/** A saved profile, an optional imported replacement, and the editor's uncommitted text. */
final class ProfileDraft {
  private final JSONObject saved;
  private JSONObject source;
  private final Map<String, String> edits = new HashMap<>();

  ProfileDraft(JSONObject profile) throws Exception {
    // Older/locally created profiles may omit fields supplied by the Rust config defaults.
    saved = Native.parse(Native.toml(profile));
    reset();
  }

  void reset() {
    replace(saved);
  }

  void replace(JSONObject parsedProfile) {
    source = parsedProfile;
    edits.clear();
  }

  JSONObject saved() {
    return saved;
  }

  private static String asText(Object value) {
    return value == null || value == JSONObject.NULL ? "" : value.toString();
  }

  String text(String section, String key) {
    String raw = edits.get(section + "." + key);
    return raw != null ? raw : asText(source.optJSONObject(section).opt(key));
  }

  void edit(String section, String key, String raw) {
    String path = section + "." + key;
    if (raw.equals(asText(source.optJSONObject(section).opt(key)))) edits.remove(path);
    else edits.put(path, raw);
  }

  private Object value(String section, String key) {
    Object original = source.optJSONObject(section).opt(key);
    String raw = edits.get(section + "." + key);
    if (raw == null) return original;
    String trimmed = raw.trim();
    if (original instanceof Number) {
      try {
        return Integer.valueOf(trimmed);
      } catch (NumberFormatException ignored) {
        return trimmed;
      } // Keep partial input until Save.
    }
    if (key.equals("advertise_ipv6") && trimmed.isEmpty()) return JSONObject.NULL;
    return trimmed;
  }

  boolean changed() {
    if (source == saved && edits.isEmpty()) return false;
    // Both sources come from the same native schema, including non-editable options like ca_file.
    for (Iterator<String> sections = saved.keys(); sections.hasNext(); ) {
      String section = sections.next();
      JSONObject before = saved.optJSONObject(section);
      Set<String> keys = new HashSet<>();
      for (Iterator<String> i = before.keys(); i.hasNext(); ) keys.add(i.next());
      for (Iterator<String> i = source.optJSONObject(section).keys(); i.hasNext(); ) keys.add(i.next());
      for (String key : keys) {
        if (!Objects.equals(before.opt(key), value(section, key))) return true;
      }
    }
    return false;
  }

  JSONObject candidate() throws JSONException {
    JSONObject result = new JSONObject(source.toString());
    for (String path : edits.keySet()) {
      int separator = path.indexOf('.');
      String section = path.substring(0, separator), key = path.substring(separator + 1);
      result.getJSONObject(section).put(key, value(section, key));
    }
    return result;
  }
}
