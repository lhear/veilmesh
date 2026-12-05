package io.veilmesh.app;

import android.app.*;
import android.content.*;
import android.net.*;
import android.os.*;
import android.system.OsConstants;
import java.net.InetAddress;
import java.nio.charset.StandardCharsets;
import java.util.*;
import java.util.concurrent.*;
import org.json.JSONArray;
import org.json.JSONObject;

public final class MeshService extends VpnService {
  static final String STOP = "io.veilmesh.app.STOP",
      START = "io.veilmesh.app.START",
      CHANGED = "io.veilmesh.app.STATE";
  static final int OFF = 0, STARTING = 1, WAITING = 2, ONLINE = 3, FAILED = 4, STOPPING = 5;
  static volatile int phase = OFF;
  static volatile JSONArray peers = new JSONArray();
  private String directoryJson = "[]";
  static volatile String endpoint = "", pubkey = "", sni = "", error = "";
  private final Handler main = new Handler(Looper.getMainLooper());
  private boolean stopping;
  private ScheduledExecutorService worker;
  private volatile boolean wanted;
  private volatile JSONObject iface;
  private long handle;
  private ScheduledFuture<?> poll, networkRefresh;
  private ConnectivityManager cm;
  private ConnectivityManager.NetworkCallback networkCallback;
  private String networkId;
  private boolean tracking;
  private volatile boolean destroyed;
  private int lastNotification = -1;
  private static final String CHANNEL = "mesh";

  static boolean active() {
    int p = phase;
    return p == STARTING || p == WAITING || p == ONLINE || p == STOPPING;
  }

  static String stateText() {
    switch (phase) {
      case STARTING:
        return "正在启动";
      case WAITING:
        return "连接信令中";
      case ONLINE:
        return endpoint.isEmpty() ? "等待 IPv6" : "已加入网络";
      case STOPPING:
        return "正在断开";
      case FAILED:
        return "连接中断";
      default:
        return "尚未连接";
    }
  }

  static int peerCount() {
    return peers.length();
  }

  private void changed() {
    sendBroadcast(new Intent(CHANGED).setPackage(getPackageName()));
  }

  private void state(int value) {
    phase = value;
    changed();
  }

  @Override
  public void onCreate() {
    super.onCreate();
    worker = Executors.newSingleThreadScheduledExecutor();
    cm = getSystemService(ConnectivityManager.class);
    if (Build.VERSION.SDK_INT >= 26)
      getSystemService(NotificationManager.class)
          .createNotificationChannel(
              new NotificationChannel(CHANNEL, "组网连接", NotificationManager.IMPORTANCE_LOW));
  }

  @Override
  public int onStartCommand(Intent intent, int flags, int id) {
    if (intent != null && STOP.equals(intent.getAction())) {
      stopRequested();
      return START_NOT_STICKY;
    }
    if (intent == null && !getSharedPreferences("runtime", 0).getBoolean("wanted", false)) {
      stopSelf();
      return START_NOT_STICKY;
    }
    if (stopping) return START_NOT_STICKY;
    if (!wanted) {
      wanted = true;
      getSharedPreferences("runtime", 0).edit().putBoolean("wanted", true).apply();
      error = "";

      state(STARTING);
      try {
        startForeground(7, notification());
      } catch (Exception e) {
        failure(e);
        return START_NOT_STICKY;
      }
      worker.execute(
          () -> {
            try {
              track();
              startCore();
            } catch (Exception e) {
              failure(e);
            }
          });
    }
    return START_STICKY;
  }

  private void track() {
    networkCallback =
        new ConnectivityManager.NetworkCallback() {
          @Override
          public void onAvailable(Network n) {
            networkEvent();
          }

          @Override
          public void onLost(Network n) {
            networkEvent();
          }

          @Override
          public void onLinkPropertiesChanged(Network n, LinkProperties lp) {
            networkEvent();
          }
        };
    cm.registerDefaultNetworkCallback(networkCallback);
    networkId = fingerprint();
    tracking = true;
  }

  private String fingerprint() {
    Network activeNetwork = cm.getActiveNetwork();
    if (activeNetwork == null) return "";
    LinkProperties properties = cm.getLinkProperties(activeNetwork);
    List<String> addresses = new ArrayList<>();
    if (properties != null)
      for (LinkAddress a : properties.getLinkAddresses()) {
        InetAddress ip = a.getAddress();
        if (!ip.isLinkLocalAddress()) addresses.add(ip.getHostAddress());
      }
    Collections.sort(addresses);
    return activeNetwork.toString() + "/" + addresses;
  }

  private void networkEvent() {
    if (destroyed || worker.isShutdown()) return;
    try {
      worker.execute(
          () -> {
            if (!wanted || !tracking) return;
            String next = fingerprint();
            if (next.equals(networkId)) return;
            networkId = next;
            if (networkRefresh != null) networkRefresh.cancel(false);
            networkRefresh =
                worker.schedule(
                    () -> {
                      if (!wanted) return;
                      try {
                        if (handle == 0) {
                          startCore();
                          return;
                        }
                        Network network = cm.getActiveNetwork();
                        setUnderlyingNetworks(network == null ? null : new Network[] {network});
                        Native.networkChanged(handle);
                      } catch (Exception e) {
                        failure(e);
                      }
                    },
                    600,
                    TimeUnit.MILLISECONDS);
          });
    } catch (RejectedExecutionException ignored) {
    }
  }

  private void startCore() throws Exception {
    if (!wanted || handle != 0) return;
    JSONObject config = Profile.load(this);
    iface = config.getJSONObject("interface");
    handle = Native.start(this, Native.toml(config).getBytes(StandardCharsets.UTF_8));
    refresh();
    poll =
        worker.scheduleWithFixedDelay(
            () -> {
              try {
                refresh();
              } catch (Exception e) {
                failure(e);
              }
            },
            2,
            2,
            TimeUnit.SECONDS);
  }

  private void refresh() throws Exception {
    if (!wanted || handle == 0) return;
    JSONObject v = (JSONObject) Native.value(Native.status(handle));
    String addr = v.isNull("endpoint") ? "" : v.getString("endpoint");
    JSONArray directory = v.getJSONArray("peers");
    String encoded = directory.toString();
    boolean directoryChanged = !directoryJson.equals(encoded);
    if (directoryChanged) {
      peers = directory;
      directoryJson = encoded;
    }
    boolean changed =
        directoryChanged
            || !endpoint.equals(addr)
            || !pubkey.equals(v.getString("key"))
            || !sni.equals(v.getString("sni"));
    endpoint = addr;
    pubkey = v.getString("key");
    sni = v.getString("sni");
    int next = v.getBoolean("signal") ? ONLINE : WAITING;
    if (phase != next || changed) state(next);
    if (lastNotification != next) {
      getSystemService(NotificationManager.class).notify(7, notification());
      lastNotification = next;
    }
  }

  // Called by the Rust runtime. Only the current peer host routes enter the TUN.
  public int establish(String peers) {
    if (!wanted) return -1;
    try {
      JSONObject i = iface;
      String addr = i.getString("address").split("/")[0];
      Builder b =
          new Builder()
              .setSession("Veilmesh")
              .setMtu(i.getInt("mtu"))
              .addAddress(addr, addr.contains(":") ? 128 : 32)
              .allowFamily(OsConstants.AF_INET)
              .allowFamily(OsConstants.AF_INET6);
      b.addDisallowedApplication(getPackageName());
      if (Build.VERSION.SDK_INT >= 29) b.setMetered(false);
      Network underlay = cm.getActiveNetwork();
      if (underlay != null) b.setUnderlyingNetworks(new Network[] {underlay});
      for (String peer : peers.split("\n"))
        if (!peer.isEmpty()) b.addRoute(peer, peer.contains(":") ? 128 : 32);
      ParcelFileDescriptor fd = b.establish();
      if (fd == null) return -1;
      return fd.detachFd();
    } catch (Exception e) {
      error = "无法建立虚拟网卡 · " + e.getMessage();
      changed();
      return -1;
    }
  }

  private Notification notification() {
    PendingIntent open =
        PendingIntent.getActivity(
            this,
            0,
            new Intent(this, MainActivity.class),
            PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
    PendingIntent stop =
        PendingIntent.getService(
            this,
            1,
            new Intent(this, MeshService.class).setAction(STOP),
            PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
    Notification.Builder b =
        Build.VERSION.SDK_INT >= 26
            ? new Notification.Builder(this, CHANNEL)
            : new Notification.Builder(this);
    return b.setContentTitle("Veilmesh")
        .setContentText(stateText())
        .setSmallIcon(R.drawable.status)
        .setContentIntent(open)
        .setOngoing(true)
        .setOnlyAlertOnce(true)
        .addAction(0, "断开连接", stop)
        .build();
  }

  private void closeCore() {
    if (poll != null) poll.cancel(false);
    long h = handle;
    handle = 0;
    peers = new JSONArray();
    directoryJson = "[]";
    endpoint = "";
    pubkey = "";
    sni = "";
    if (h != 0) Native.stop(h);
  }

  private void failure(Exception e) {
    String reason = e.getMessage() == null ? e.getClass().getSimpleName() : e.getMessage();
    main.post(() -> shutdown(reason));
  }

  private void stopRequested() {
    main.post(() -> shutdown(null));
  }

  // Android keeps a VPN bound while its descriptor is open. Release the fd before stopSelf.
  private void shutdown(String reason) {
    if (stopping || destroyed) return;
    stopping = true;
    wanted = false;
    getSharedPreferences("runtime", 0).edit().putBoolean("wanted", false).apply();
    state(STOPPING);
    worker.execute(
        () -> {
          String problem = reason;
          try {
            cleanup();
          } catch (Exception e) {
            problem = e.getMessage();
          }
          final String outcome = problem;
          main.post(
              () -> {
                error = outcome == null ? "" : outcome;
                state(outcome == null ? OFF : FAILED);
                stopForeground(true);
                stopSelf();
              });
        });
  }

  private void cleanup() {
    tracking = false;
    if (networkRefresh != null) networkRefresh.cancel(false);
    if (networkCallback != null) {
      try {
        cm.unregisterNetworkCallback(networkCallback);
      } catch (IllegalArgumentException ignored) {
      }
      networkCallback = null;
    }
    closeCore();
  }

  @Override
  public void onRevoke() {
    stopRequested();
  }

  @Override
  public void onDestroy() {
    destroyed = true;
    wanted = false;
    if (!stopping) {
      worker.execute(
          () -> {
            try {
              cleanup();
            } finally {
              state(OFF);
            }
          });
    }
    worker.shutdown();
    stopForeground(true);
    super.onDestroy();
  }
}
