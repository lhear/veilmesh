package io.veilmesh.app;

import static io.veilmesh.app.Design.*;

import android.animation.Animator;
import android.animation.AnimatorListenerAdapter;
import android.animation.ValueAnimator;
import android.app.*;
import android.content.*;
import android.graphics.Typeface;
import android.net.Uri;
import android.net.VpnService;
import android.os.*;
import android.text.InputType;
import android.view.*;
import android.view.animation.DecelerateInterpolator;
import android.view.inputmethod.InputMethodManager;
import android.widget.*;
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.util.LinkedHashMap;
import java.util.Map;
import org.json.JSONArray;
import org.json.JSONObject;

public final class MainActivity extends Activity {
  private static final int VPN = 10, IMPORT = 11, EXPORT = 12;
  private int tab;
  private boolean advanced;
  private ProfileDraft draft;
  private FrameLayout pages;
  private LinearLayout advancedFields, saveButton, importButton;
  private View editingNotice, advancedToggle;
  private TextView advancedTitle;
  private Glyph advancedArrow;
  private ValueAnimator accordion;
  private final LinearLayout[] tabs = new LinearLayout[3];
  private final Glyph[] tabIcons = new Glyph[3];
  private final TextView[] tabNames = new TextView[3];
  private final int[] scrollPositions = new int[3];
  private TextView statusBadge, connectCaption, peerCount, failureText;
  private LinearLayout connectButton, peerList;
  private TextView peerHeading;
  private JSONArray displayedPeers;
  private String detailKey;
  private TextView detailAddress, detailEndpoint, detailSni, detailPublicKey, detailState;
  private AlertDialog nodeDialog;
  private boolean peersWereActive;
  private android.window.OnBackInvokedCallback backCallback;
  private LinearLayout root, body, nav;
  private ScrollView scroll;
  private final Map<String, EditText> fields = new LinkedHashMap<>();
  private final BroadcastReceiver receiver =
      new BroadcastReceiver() {
        public void onReceive(Context ctx, Intent i) {
          refreshState();
        }
      };

  @Override
  public void onCreate(Bundle state) {
    super.onCreate(state);
    getWindow().setStatusBarColor(PAPER);
    getWindow().setNavigationBarColor(PAPER);
    getWindow()
        .getDecorView()
        .setSystemUiVisibility(
            View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR
                | (Build.VERSION.SDK_INT >= 26 ? View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR : 0));
    try {
      Object retained = getLastNonConfigurationInstance();
      draft =
          retained instanceof ProfileDraft
              ? (ProfileDraft) retained
              : new ProfileDraft(Profile.load(this));
    } catch (Exception e) {
      message("无法读取配置", e.getMessage());
      return;
    }
    if (state != null) {
      tab = state.getInt("tab");
      advanced = state.getBoolean("advanced");
      int[] offsets = state.getIntArray("scroll");
      if (offsets != null)
        System.arraycopy(offsets, 0, scrollPositions, 0, Math.min(3, offsets.length));
    }
    buildShell();
    renderPage(0);
    updateBackAction();
  }

  @Override
  protected void onResume() {
    super.onResume();
    if (draft == null) return;
    if (Build.VERSION.SDK_INT >= 33)
      registerReceiver(
          receiver, new IntentFilter(MeshService.CHANGED), Context.RECEIVER_NOT_EXPORTED);
    else registerReceiver(receiver, new IntentFilter(MeshService.CHANGED));
    refreshState();
  }

  @Override
  protected void onPause() {
    if (draft != null) unregisterReceiver(receiver);
    super.onPause();
  }

  @Override
  public Object onRetainNonConfigurationInstance() {
    return draft;
  }

  @Override
  protected void onSaveInstanceState(Bundle b) {
    super.onSaveInstanceState(b);
    b.putInt("tab", tab);
    b.putBoolean("advanced", advanced);
    if (scroll != null) scrollPositions[tab] = scroll.getScrollY();
    b.putIntArray("scroll", scrollPositions);
  }

  private void updateBackAction() {
    if (Build.VERSION.SDK_INT < 33) return;
    if (tab != 0 && backCallback == null) {
      backCallback = () -> go(0);
      getOnBackInvokedDispatcher()
          .registerOnBackInvokedCallback(
              android.window.OnBackInvokedDispatcher.PRIORITY_DEFAULT, backCallback);
    } else if (tab == 0 && backCallback != null) {
      getOnBackInvokedDispatcher().unregisterOnBackInvokedCallback(backCallback);
      backCallback = null;
    }
  }

  @Override
  protected void onDestroy() {
    if (Build.VERSION.SDK_INT >= 33 && backCallback != null)
      getOnBackInvokedDispatcher().unregisterOnBackInvokedCallback(backCallback);
    if (nodeDialog != null) nodeDialog.dismiss();
    cancelAccordion();
    super.onDestroy();
  }

  private void message(String title, String msg) {
    new AlertDialog.Builder(this)
        .setTitle(title)
        .setMessage(msg)
        .setPositiveButton("好", null)
        .show();
  }

  private void toast(String msg) {
    Toast.makeText(this, msg, Toast.LENGTH_SHORT).show();
  }

  private int d(int v) {
    return dp(this, v);
  }

  private LinearLayout column() {
    LinearLayout v = new LinearLayout(this);
    v.setOrientation(1);
    return v;
  }

  private LinearLayout row() {
    LinearLayout v = new LinearLayout(this);
    v.setGravity(Gravity.CENTER_VERTICAL);
    return v;
  }

  private void pad(View v, int x, int y) {
    v.setPadding(d(x), d(y), d(x), d(y));
  }

  private void gap(LinearLayout l, int h) {
    l.addView(new View(this), 1, d(h));
  }

  private void spacer(LinearLayout l) {
    l.addView(new View(this), new LinearLayout.LayoutParams(0, 1, 1));
  }

  private TextView label(String s, int size, int color, boolean bold) {
    return text(this, s, size, color, bold);
  }

  private TextView mono(String s, int size, int color) {
    TextView v = label(s, size, color, false);
    v.setTypeface(Typeface.MONOSPACE);
    return v;
  }

  private void glyph(LinearLayout l, String kind, int color, int size) {
    l.addView(new Glyph(this, kind, color), d(size), d(size));
  }

  private View iconButton(String kind, String desc, Runnable fn) {
    FrameLayout f = new FrameLayout(this);
    f.setBackground(shape(this, WHITE, 16, LINE));
    f.setContentDescription(desc);
    f.addView(
        new Glyph(this, kind, INK), new FrameLayout.LayoutParams(d(20), d(20), Gravity.CENTER));
    action(f, fn);
    return f;
  }

  private JSONObject signal() {
    return draft.saved().optJSONObject("signal");
  }

  private JSONObject iface() {
    return draft.saved().optJSONObject("interface");
  }

  private String ip() {
    return iface().optString("address").split("/")[0];
  }

  private String host() {
    try {
      return new java.net.URI(signal().getString("url")).getHost();
    } catch (Exception e) {
      return "MQTT";
    }
  }

  private String appVersion() {
    try {
      String version = getPackageManager().getPackageInfo(getPackageName(), 0).versionName;
      return version == null || version.isEmpty() ? "未知" : version;
    } catch (android.content.pm.PackageManager.NameNotFoundException e) {
      return "未知";
    }
  }

  private void buildShell() {
    root = column();
    root.setBackgroundColor(PAPER);
    root.setFocusableInTouchMode(true);
    setContentView(root);
    root.setOnApplyWindowInsetsListener(
        (v, i) -> {
          if (Build.VERSION.SDK_INT >= 35) {
            android.graphics.Insets edges =
                i.getInsets(
                    WindowInsets.Type.systemBars()
                        | WindowInsets.Type.displayCutout()
                        | WindowInsets.Type.ime());
            v.setPadding(edges.left, edges.top, edges.right, edges.bottom);
          }
          return i;
        });
    LinearLayout header = row();
    header.setPadding(d(22), d(10), d(20), d(6));
    ImageView mark = new ImageView(this);
    mark.setImageResource(R.drawable.mark);
    header.addView(mark, d(34), d(34));
    TextView brand = label("Veilmesh", 23, INK, true);
    brand.setLetterSpacing(-.04f);
    brand.setPadding(d(9), 0, 0, 0);
    header.addView(brand);
    spacer(header);
    header.addView(
        iconButton(
            "help",
            "使用说明",
            () ->
                message(
                    "关于 Veilmesh",
                    "版本 " + appVersion() + "\n\n"
                        + "通过 MQTT 发现同一房间的节点，使用 IPv6 与 QUIC 点对点传输。只有已发现节点的虚拟地址进入 VPN。\n\n"
                        + "在配置页导出房间文件，交给其他设备，并为每台设备设置不同的虚拟地址。")),
        d(44),
        d(44));
    root.addView(header);
    pages = new FrameLayout(this);
    root.addView(pages, new LinearLayout.LayoutParams(-1, 0, 1));
    View border = new View(this);
    border.setBackgroundColor(LINE);
    root.addView(border, -1, d(1));
    nav = row();
    pad(nav, 10, 6);
    root.addView(nav);
    String[] names = {"概览", "节点", "配置"}, icons = {"overview", "nodes", "settings"};
    for (int i = 0; i < 3; i++) {
      final int index = i;
      LinearLayout cell = column();
      cell.setGravity(Gravity.CENTER);
      nav.addView(cell, new LinearLayout.LayoutParams(0, d(48), 1));
      tabs[i] = cell;
      tabIcons[i] = new Glyph(this, icons[i], SUB);
      cell.addView(tabIcons[i], d(18), d(18));
      gap(cell, 3);
      TextView caption = label(names[i], 11, tab == i ? GREEN : SUB, tab == i);
      tabNames[i] = caption;
      caption.setGravity(Gravity.CENTER);
      cell.addView(caption);
      cell.setContentDescription(names[i]);
      cell.setSelected(tab == i);
      action(cell, () -> go(index));
    }
  }

  private boolean motionEnabled() {
    if (Build.VERSION.SDK_INT >= 26) return ValueAnimator.areAnimatorsEnabled();
    return android.provider.Settings.Global.getFloat(
            getContentResolver(), android.provider.Settings.Global.ANIMATOR_DURATION_SCALE, 1f)
        > 0f;
  }

  private void renderPage(int direction) {
    cancelAccordion();
    fields.clear();
    pages.removeAllViews();
    scroll = new ScrollView(this);
    scroll.setVerticalScrollBarEnabled(false);
    scroll.setFillViewport(true);
    pages.addView(scroll);
    body = column();
    body.setPadding(d(20), d(15), d(20), d(20));
    scroll.addView(body);
    if (tab == 0) dashboard();
    else if (tab == 1) nodes();
    else settings();
    for (int i = 0; i < tabs.length; i++) {
      boolean selected = i == tab;
      tabs[i].setSelected(selected);
      tabs[i].setBackground(selected ? shape(this, MINT, 15, 0) : null);
      tabIcons[i].setColor(selected ? GREEN : SUB);
      tabNames[i].setTextColor(selected ? GREEN : SUB);
      tabNames[i].setTypeface(
          Typeface.create(selected ? "sans-serif-medium" : "sans-serif", Typeface.NORMAL));
    }
    refreshState();
    ScrollView page = scroll;
    int offset = scrollPositions[tab];
    if (offset > 0) page.post(() -> page.scrollTo(0, offset));
    if (direction != 0 && motionEnabled()) {
      page.setTranslationX(direction * d(10));
      page.setAlpha(.80f);
      page.animate()
          .translationX(0)
          .alpha(1)
          .setDuration(145)
          .setInterpolator(new DecelerateInterpolator())
          .start();
    }
  }

  private void go(int index) {
    if (index == tab) return;
    if (tab == 2 && draft.changed()) {
      new AlertDialog.Builder(this)
          .setTitle("放弃未保存的修改？")
          .setNegativeButton("继续编辑", null)
          .setPositiveButton("放弃", (dialog, which) -> switchTab(index))
          .show();
    } else switchTab(index);
  }

  private void switchTab(int index) {
    if (tab == 2) {
      hideKeyboard();
      draft.reset();
    }
    scrollPositions[tab] = scroll.getScrollY();
    int direction = Integer.compare(index, tab);
    tab = index;
    renderPage(direction);
    updateBackAction();
  }

  private void hideKeyboard() {
    getSystemService(InputMethodManager.class).hideSoftInputFromWindow(root.getWindowToken(), 0);
    root.requestFocus();
  }

  private void heading(String title) {
    body.addView(label(title, 32, INK, true));
    gap(body, 18);
  }

  private void section(String s) {
    gap(body, 22);
    body.addView(label(s, 18, INK, true));
    gap(body, 10);
  }

  private LinearLayout card() {
    LinearLayout v = column();
    v.setBackground(shape(this, WHITE, 18, LINE));
    body.addView(v, -1, -2);
    return v;
  }

  private TextView item(LinearLayout group, String icon, String title, String val, Runnable click) {
    LinearLayout r = row();
    pad(r, 14, 12);
    r.setMinimumHeight(d(60));
    group.addView(r);
    FrameLayout f = new FrameLayout(this);
    f.setBackground(shape(this, MINT, 10, 0));
    f.addView(
        new Glyph(this, icon, GREEN), new FrameLayout.LayoutParams(d(18), d(18), Gravity.CENTER));
    r.addView(f, d(34), d(34));
    LinearLayout words = column();
    words.setPadding(d(12), 0, d(6), 0);
    r.addView(words, new LinearLayout.LayoutParams(0, -2, 1));
    words.addView(label(title, 15, INK, true));
    TextView detail = label(val, 13, SUB, false);
    if (!val.isEmpty()) {
      gap(words, 3);
      words.addView(detail);
    }
    if (click != null) {
      glyph(r, "arrow", SUB, 15);
      action(r, click);
    }
    return detail;
  }

  private void divider(LinearLayout g) {
    View v = new View(this);
    v.setBackgroundColor(LINE);
    LinearLayout.LayoutParams p = new LinearLayout.LayoutParams(-1, d(1));
    p.leftMargin = d(60);
    p.rightMargin = d(14);
    g.addView(v, p);
  }

  private LinearLayout button(String title, String icon, int bg, int fg, Runnable fn) {
    return button(label(title, 15, fg, true), icon, bg, fg, fn);
  }

  private LinearLayout button(TextView caption, String icon, int bg, int fg, Runnable fn) {
    LinearLayout b = row();
    b.setGravity(Gravity.CENTER);
    b.setBackground(shape(this, bg, 14, 0));
    b.setMinimumHeight(d(48));
    if (icon != null) {
      glyph(b, icon, fg, 18);
      View space = new View(this);
      b.addView(space, d(8), 1);
    }
    b.addView(caption);
    b.setContentDescription(caption.getText());
    action(b, fn);
    return b;
  }

  private void dashboard() {
    heading("网络概览");
    FrameLayout hero = new FrameLayout(this);
    hero.setBackground(shape(this, FOREST, 22, 0));
    hero.setClipToOutline(true);
    body.addView(hero, -1, -2);
    hero.addView(new Contours(this), new FrameLayout.LayoutParams(-1, d(136), Gravity.TOP));
    LinearLayout inner = column();
    pad(inner, 20, 19);
    hero.addView(inner);
    LinearLayout status = row();
    TextView badge = label("●  " + MeshService.stateText(), 12, LIME, true);
    badge.setBackground(shape(this, 0xff285447, 20, 0));
    pad(badge, 11, 6);
    statusBadge = badge;
    status.addView(badge);
    inner.addView(status);
    gap(inner, 20);
    inner.addView(label("本机虚拟地址", 12, 0xffc7d9ca, false));
    gap(inner, 4);
    TextView address = mono(ip(), ip().length() > 16 ? 21 : 32, WHITE);
    address.setLetterSpacing(-.055f);
    inner.addView(address);
    gap(inner, 18);
    connectCaption = label("", 15, FOREST, true);
    connectButton = button(connectCaption, "connect", LIME, FOREST, this::toggle);
    inner.addView(connectButton, -1, -2);
    failureText = label("", 13, 0xff9c4132, false);
    failureText.setPadding(0, d(8), 0, 0);
    body.addView(failureText);
    section("当前网络");
    LinearLayout info = card();
    item(info, "box", "房间", signal().optString("room"), () -> go(2));
    divider(info);
    item(info, "signal", "信令服务器", host(), () -> go(2));
    section("网络节点");
    LinearLayout n = card();
    peerCount = item(n, "nodes", "已发现节点", MeshService.peerCount() + " 个对端", () -> go(1));
  }

  private void nodes() {
    heading("网络节点");
    LinearLayout mine = card();
    item(mine, "shield", "本机节点", ip(), () -> showNode(null));
    gap(body, 22);
    peerHeading = label("", 18, INK, true);
    body.addView(peerHeading);
    gap(body, 10);
    peerList = card();
    displayedPeers = null;
  }

  private void refreshPeers() {
    JSONArray directory = MeshService.peers;
    boolean active = MeshService.active();
    if (nodeDialog != null) updateNodeDetails(directory);
    if (directory == displayedPeers && active == peersWereActive) return;
    displayedPeers = directory;
    peersWereActive = active;
    peerHeading.setText("房间对端 · " + MeshService.peerCount());
    LinearLayout peers = peerList;
    peers.removeAllViews();
    pad(peers, 0, 0);
    if (directory.length() == 0) {
      pad(peers, 18, 24);
      glyph(peers, "nodes", GREEN, 26);
      gap(peers, 15);
      peers.addView(label(MeshService.active() ? "尚未发现对端" : "网络已断开", 17, INK, true));
      gap(peers, 7);
      peers.addView(label("让其他设备加入同一房间，并使用不同的虚拟地址。", 14, SUB, false));
    } else {
      for (int i = 0; i < directory.length(); i++) {
        JSONObject peer = directory.optJSONObject(i);
        if (i > 0) divider(peers);
        item(
            peers,
            "nodes",
            peer.optString("address"),
            peer.optString("sni") + "\n" + routeState(peer),
            () -> showNode(peer));
      }
    }
  }

  private String routeState(JSONObject peer) {
    switch (peer.optString("route")) {
      case "ready":
        return "主机路由已建立";
      case "conflict":
        return "虚拟地址冲突";
      default:
        return "等待安装路由";
    }
  }

  private TextView detailField(LinearLayout content, String title) {
    gap(content, 12);
    content.addView(label(title, 13, SUB, true));
    gap(content, 3);
    TextView value = mono("", 15, INK);
    value.setTextIsSelectable(true);
    content.addView(value);
    return value;
  }

  private void showNode(JSONObject peer) {
    detailKey = peer == null ? null : peer.optString("key");
    ScrollView panel = new ScrollView(this);
    LinearLayout content = column();
    pad(content, 24, 8);
    panel.addView(content);
    detailState = label("", 14, GREEN, true);
    content.addView(detailState);
    detailAddress = detailField(content, "虚拟地址");
    detailAddress.setText(peer == null ? ip() : peer.optString("address"));
    detailEndpoint = detailField(content, "IPv6 端点");
    detailSni = detailField(content, "SNI");
    detailPublicKey = detailField(content, "ECDSA P-384 公钥");
    updateNodeDetails(MeshService.peers);
    nodeDialog =
        new AlertDialog.Builder(this)
            .setTitle(peer == null ? "本机节点" : "对端详情")
            .setView(panel)
            .setPositiveButton("完成", null)
            .setNeutralButton("复制虚拟地址", null)
            .create();
    nodeDialog.setOnDismissListener(dialog -> nodeDialog = null);
    nodeDialog.show();
    nodeDialog
        .getButton(AlertDialog.BUTTON_NEUTRAL)
        .setOnClickListener(
            v -> {
              getSystemService(android.content.ClipboardManager.class)
                  .setPrimaryClip(ClipData.newPlainText("节点地址", detailAddress.getText()));
              toast("已复制虚拟地址");
            });
  }

  private void updateNodeDetails(JSONArray directory) {
    JSONObject peer = null;
    if (detailKey != null) {
      for (int i = 0; i < directory.length(); i++) {
        JSONObject current = directory.optJSONObject(i);
        if (detailKey.equals(current.optString("key"))) {
          peer = current;
          break;
        }
      }
      if (peer == null) {
        detailState.setText("节点已离线");
        return;
      }
    }
    String endpoint = peer == null ? MeshService.endpoint : peer.optString("endpoint");
    String sni = peer == null ? MeshService.sni : peer.optString("sni");
    String key = peer == null ? MeshService.pubkey : detailKey;
    detailState.setText(peer == null ? MeshService.stateText() : routeState(peer));
    detailAddress.setText(peer == null ? ip() : peer.optString("address"));
    detailEndpoint.setText(endpoint.isEmpty() ? "尚未获取" : endpoint);
    detailSni.setText(sni.isEmpty() ? "尚未获取" : sni);
    detailPublicKey.setText(key.isEmpty() ? "尚未获取" : key);
  }

  private void field(
      LinearLayout group,
      String title,
      String section,
      String key,
      boolean secret,
      boolean integer) {
    LinearLayout block = column();
    pad(block, 14, 9);
    group.addView(block);
    TextView t = label(title, 13, SUB, true);
    block.addView(t);
    EditText e = new EditText(this);
    e.setSaveEnabled(false);
    e.setId(View.generateViewId());
    t.setLabelFor(e.getId());
    e.setSingleLine();
    e.setTextSize(15);
    e.setTextColor(INK);
    e.setMinHeight(d(42));
    e.setInputType(
        integer
            ? InputType.TYPE_CLASS_NUMBER
            : InputType.TYPE_CLASS_TEXT
                | (secret
                    ? InputType.TYPE_TEXT_VARIATION_PASSWORD
                    : InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS));
    if (secret) e.setTypeface(Typeface.MONOSPACE);
    e.setText(draft.text(section, key));
    e.setEnabled(!MeshService.active());
    e.setContentDescription(title);
    LinearLayout input = row();
    block.addView(input);
    input.addView(e, new LinearLayout.LayoutParams(0, -2, 1));
    if (secret) {
      TextView show = label("显示", 13, GREEN, true);
      show.setGravity(Gravity.CENTER);
      input.addView(show, d(44), d(42));
      action(
          show,
          () -> {
            int start = e.getSelectionStart(), end = e.getSelectionEnd();
            boolean hidden = e.getTransformationMethod() != null;
            e.setTransformationMethod(
                hidden ? null : android.text.method.PasswordTransformationMethod.getInstance());
            show.setText(hidden ? "隐藏" : "显示");
            if (start >= 0 && end >= 0) e.setSelection(start, end);
          });
    }
    fields.put(section + "." + key, e);
    e.addTextChangedListener(
        new android.text.TextWatcher() {
          public void beforeTextChanged(CharSequence s, int st, int c, int a) {}

          public void onTextChanged(CharSequence s, int st, int before, int count) {
            draft.edit(section, key, s.toString());
            updateSaveButton();
          }

          public void afterTextChanged(android.text.Editable s) {}
        });
  }

  private void settings() {
    heading("网络配置");
    TextView notice = label("断开当前连接后可修改配置。", 14, SUB, false);
    notice.setPadding(0, 0, 0, d(12));
    editingNotice = notice;
    body.addView(notice);
    LinearLayout file = row();
    body.addView(file);
    importButton = button("导入配置", "file", MINT, GREEN, this::openFile);
    file.addView(importButton, new LinearLayout.LayoutParams(0, d(46), 1));
    file.addView(new View(this), d(8), 1);
    file.addView(
        button("导出房间", "box", MINT, GREEN, this::exportFile),
        new LinearLayout.LayoutParams(0, d(46), 1));
    section("房间与信令");
    LinearLayout a = card();
    field(a, "房间名称", "signal", "room", false, false);
    field(a, "房间密钥", "signal", "room_key", true, false);
    field(a, "MQTT 地址", "signal", "url", true, false);
    section("本机接口");
    LinearLayout b = card();
    field(b, "虚拟地址 / 前缀", "interface", "address", false, false);
    field(b, "SNI（可选）", "interface", "sni", false, false);
    gap(body, 12);
    LinearLayout more = card();
    LinearLayout header = row();
    pad(header, 14, 12);
    more.addView(header);
    FrameLayout icon = new FrameLayout(this);
    icon.setBackground(shape(this, MINT, 10, 0));
    icon.addView(
        new Glyph(this, "settings", GREEN),
        new FrameLayout.LayoutParams(d(18), d(18), Gravity.CENTER));
    header.addView(icon, d(34), d(34));
    LinearLayout words = column();
    words.setPadding(d(12), 0, d(6), 0);
    header.addView(words, new LinearLayout.LayoutParams(0, -2, 1));
    advancedTitle = label("高级选项", 15, INK, true);
    words.addView(advancedTitle);
    gap(words, 3);
    words.addView(label("MTU、保活、固定端点与节点身份", 13, SUB, false));
    advancedArrow = new Glyph(this, "arrow", SUB);
    header.addView(advancedArrow, d(15), d(15));
    advancedToggle = header;
    action(header, () -> showAdvanced(!advanced, true));
    advancedFields = column();
    more.addView(advancedFields, -1, -2);
    field(advancedFields, "MTU", "interface", "mtu", false, true);
    field(advancedFields, "MQTT 保活（秒）", "signal", "keep_alive_secs", false, true);
    field(advancedFields, "QUIC 保活（秒）", "interface", "keepalive_secs", false, true);
    field(advancedFields, "空闲释放（秒）", "interface", "linger_secs", false, true);
    field(advancedFields, "UDP 端口（0 自动）", "interface", "listen_port", false, true);
    field(advancedFields, "通告 IPv6（可选）", "interface", "advertise_ipv6", false, false);
    field(advancedFields, "ECDSA P-384 私钥", "interface", "private_key", true, false);
    showAdvanced(advanced, false);
    gap(body, 16);
    saveButton = button("保存配置", null, GREEN, WHITE, this::save);
    body.addView(saveButton);
  }

  private void setAvailable(View v, boolean enabled) {
    v.setEnabled(enabled);
    v.setAlpha(enabled ? 1f : .50f);
  }

  private void updateSaveButton() {
    if (saveButton != null) setAvailable(saveButton, !MeshService.active() && draft.changed());
  }

  private void refreshState() {
    if (tab == 0) {
      statusBadge.setText("●  " + MeshService.stateText());
      String title = MeshService.active() ? "断开连接" : "连接网络";
      if (MeshService.phase == MeshService.STOPPING) title = "正在断开";
      connectCaption.setText(title);
      connectButton.setContentDescription(title);
      setAvailable(connectButton, MeshService.phase != MeshService.STOPPING);
      peerCount.setText(MeshService.peerCount() + " 个对端");
      failureText.setText(MeshService.error);
      failureText.setVisibility(MeshService.phase == MeshService.FAILED ? View.VISIBLE : View.GONE);
    } else if (tab == 1) refreshPeers();
    else {
      boolean active = MeshService.active();
      editingNotice.setVisibility(active ? View.VISIBLE : View.GONE);
      setAvailable(importButton, !active);
      for (EditText editor : fields.values()) editor.setEnabled(!active);
      updateSaveButton();
    }
  }

  private void cancelAccordion() {
    if (accordion != null) {
      accordion.removeAllListeners();
      accordion.cancel();
      accordion = null;
    }
  }

  private void showAdvanced(boolean open, boolean animate) {
    cancelAccordion();
    int start = advancedFields.getVisibility() == View.GONE ? 0 : advancedFields.getHeight();
    advanced = open;
    advancedTitle.setText(open ? "收起高级选项" : "高级选项");
    advancedToggle.setContentDescription(open ? "收起高级选项" : "展开高级选项");
    if (Build.VERSION.SDK_INT >= 30) advancedToggle.setStateDescription(open ? "已展开" : "已收起");
    if (!open && advancedFields.hasFocus()) hideKeyboard();
    advancedArrow.animate().cancel();
    if (!animate || !motionEnabled() || !advancedFields.isAttachedToWindow()) {
      advancedFields.getLayoutParams().height = ViewGroup.LayoutParams.WRAP_CONTENT;
      advancedFields.setVisibility(open ? View.VISIBLE : View.GONE);
      advancedFields.requestLayout();
      advancedArrow.setRotation(open ? 90 : 0);
      return;
    }
    int width = ((View) advancedFields.getParent()).getWidth();
    advancedFields.measure(
        View.MeasureSpec.makeMeasureSpec(width, View.MeasureSpec.EXACTLY),
        View.MeasureSpec.makeMeasureSpec(0, View.MeasureSpec.UNSPECIFIED));
    int end = open ? advancedFields.getMeasuredHeight() : 0;
    advancedFields.setVisibility(View.VISIBLE);
    advancedFields.getLayoutParams().height = start;
    advancedFields.requestLayout();
    advancedArrow.animate().rotation(open ? 90 : 0).setDuration(180).start();
    accordion = ValueAnimator.ofInt(start, end);
    accordion.setDuration(190);
    accordion.setInterpolator(new DecelerateInterpolator());
    accordion.addUpdateListener(
        a -> {
          advancedFields.getLayoutParams().height = (int) a.getAnimatedValue();
          advancedFields.requestLayout();
        });
    accordion.addListener(
        new AnimatorListenerAdapter() {
          @Override
          public void onAnimationEnd(Animator a) {
            advancedFields.setVisibility(open ? View.VISIBLE : View.GONE);
            advancedFields.getLayoutParams().height = ViewGroup.LayoutParams.WRAP_CONTENT;
            advancedFields.requestLayout();
            accordion = null;
          }
        });
    accordion.start();
  }

  private void save() {
    if (MeshService.active() || !draft.changed()) return;
    try {
      JSONObject candidate = draft.candidate();
      if (candidate.getJSONObject("interface").optString("private_key").isEmpty())
        throw new IllegalArgumentException("请填写本机私钥");
      ProfileDraft next = new ProfileDraft(candidate);
      Profile.save(this, next.saved());
      draft = next;
      toast("配置已保存");
      switchTab(0);
    } catch (Exception e) {
      message("配置有误", e.getMessage());
    }
  }

  private void toggle() {
    if (MeshService.active()) {
      startService(new Intent(this, MeshService.class).setAction(MeshService.STOP));
      return;
    }
    try {
      Intent prepare = VpnService.prepare(this);
      if (prepare != null) startActivityForResult(prepare, VPN);
      else startMesh();
    } catch (RuntimeException e) {
      message("无法启动 VPN", e.getMessage());
    }
  }

  private void startMesh() {
    Intent i = new Intent(this, MeshService.class).setAction(MeshService.START);
    if (Build.VERSION.SDK_INT >= 26) startForegroundService(i);
    else startService(i);
    if (Build.VERSION.SDK_INT >= 33
        && checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS)
            != android.content.pm.PackageManager.PERMISSION_GRANTED)
      requestPermissions(new String[] {android.Manifest.permission.POST_NOTIFICATIONS}, 13);
  }

  private void openFile() {
    if (MeshService.active()) {
      toast("请先断开连接");
      return;
    }
    Intent i =
        new Intent(Intent.ACTION_OPEN_DOCUMENT)
            .addCategory(Intent.CATEGORY_OPENABLE)
            .setType("*/*");
    startActivityForResult(i, IMPORT);
  }

  private void exportFile() {
    if (draft.changed()) {
      toast("请先保存配置");
      return;
    }
    Intent i =
        new Intent(Intent.ACTION_CREATE_DOCUMENT)
            .addCategory(Intent.CATEGORY_OPENABLE)
            .setType("application/octet-stream")
            .putExtra(Intent.EXTRA_TITLE, "veilmesh-room.toml");
    startActivityForResult(i, EXPORT);
  }

  @Override
  protected void onActivityResult(int req, int result, Intent data) {
    super.onActivityResult(req, result, data);
    if (result != RESULT_OK) {
      if (req == VPN) toast("VPN 授权已取消");
      return;
    }
    if (req == VPN) {
      startMesh();
      return;
    }
    if (data == null || data.getData() == null) return;
    Uri uri = data.getData();
    try {
      if (req == EXPORT) {
        JSONObject export = new JSONObject(Profile.load(this).toString());
        export
            .getJSONObject("interface")
            .put("private_key", "")
            .put("sni", "")
            .remove("advertise_ipv6");
        try (OutputStream out = getContentResolver().openOutputStream(uri, "wt")) {
          if (out == null) throw new IOException("无法写入");
          out.write(Native.toml(export).getBytes(StandardCharsets.UTF_8));
        }
        toast("房间文件已导出，不含本机私钥");
      } else if (req == IMPORT) {
        ByteArrayOutputStream text = new ByteArrayOutputStream();
        try (InputStream in = getContentResolver().openInputStream(uri)) {
          if (in == null) throw new IOException("无法读取");
          byte[] buf = new byte[4096];
          int n;
          while ((n = in.read(buf)) != -1) {
            if (text.size() + n > 65536) throw new IOException("文件超过 64 KiB");
            text.write(buf, 0, n);
          }
        }
        JSONObject imported = Native.parse(text.toString("UTF-8"));
        if (imported.getJSONObject("interface").optString("private_key").isEmpty())
          imported
              .getJSONObject("interface")
              .put(
                  "private_key",
                  Profile.load(this).getJSONObject("interface").getString("private_key"));
        draft.replace(imported);
        hideKeyboard();
        scrollPositions[2] = 0;
        renderPage(0);
        toast(draft.changed() ? "已导入，请确认虚拟地址后保存" : "导入内容与当前配置相同");
      }
    } catch (Exception e) {
      message("文件操作失败", e.getMessage());
    }
  }

  @Override
  public void onBackPressed() {
    if (tab != 0) {
      go(0);
      return;
    }
    super.onBackPressed();
  }
}
