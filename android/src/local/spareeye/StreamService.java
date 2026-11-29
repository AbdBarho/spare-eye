package local.spareeye;

import android.app.Notification;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.graphics.Rect;
import android.graphics.SurfaceTexture;
import android.hardware.camera2.CameraCaptureSession;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraDevice;
import android.hardware.camera2.CameraManager;
import android.hardware.camera2.CaptureRequest;
import android.hardware.camera2.CaptureResult;
import android.hardware.camera2.TotalCaptureResult;
import android.hardware.camera2.params.StreamConfigurationMap;
import android.media.AudioFormat;
import android.media.AudioRecord;
import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaCodecList;
import android.media.MediaFormat;
import android.media.MediaRecorder;
import android.net.Uri;
import android.os.BatteryManager;
import android.os.Binder;
import android.os.Build;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.IBinder;
import android.os.Looper;
import android.os.PowerManager;
import android.os.SystemClock;
import android.util.Log;
import android.util.Range;
import android.util.Size;
import android.view.Surface;

import java.io.BufferedReader;
import java.io.FileReader;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.TreeSet;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;

/**
 * Streams the camera (H.264 Annex B) and microphone (PCM s16le mono 48 kHz) to the PC over
 * localhost TCP ports reached through `adb forward`, and applies the battery charge limit.
 *
 * Ports (video and audio serve one client at a time, on their accept thread):
 *   27183 video   - phone sends one "video ..." line describing the stream, then H.264. The phone
 *                   closes the connection when that description changes.
 *   27184 audio   - phone sends PCM.
 *   27185 control - phone sends a "settings ..." line on connect and whenever it changes. The PC
 *                   sends "set key=value ..." to change settings and "refocus" to focus a locked
 *                   focus again.
 */
public class StreamService extends Service {
    static final String TAG = "SpareEye";
    static final int VIDEO_PORT = 27183;
    static final int AUDIO_PORT = 27184;
    static final int CONTROL_PORT = 27185;
    static final int AUDIO_RATE = 48000;
    static final String CHARGE_CONTROL = "/sys/class/power_supply/battery/battery_charging_enabled";
    static final int CHARGE_HYSTERESIS = 10;
    static final int PREVIEW_MAX_WIDTH = 1280;
    static final long SETTLE_MS = 2000; // a lock is set once the camera settles, or after this long

    /** Live state shown in the app and the notification. */
    static final class Status implements Cloneable {
        int pcConnections;
        boolean cameraStreaming;
        boolean micStreaming;
        String cameraError;
        int batteryPct = -1;
        boolean plugged;
        Boolean chargingEnabled; // null = unknown
        String chargeError; // why the charge limit is not working, or null

        Status copy() {
            try {
                return (Status) clone();
            } catch (CloneNotSupportedException e) {
                throw new AssertionError(e);
            }
        }
    }

    interface Listener {
        void onChanged();
    }

    private interface Client {
        void serve(Socket s) throws Exception;
    }

    final class LocalBinder extends Binder {
        StreamService service() {
            return StreamService.this;
        }
    }

    private final LocalBinder binder = new LocalBinder();
    private final Handler main = new Handler(Looper.getMainLooper());
    private final List<Listener> listeners = new CopyOnWriteArrayList<>();
    private final List<Socket> controlClients = new CopyOnWriteArrayList<>();
    private final ExecutorService controlWriter = Executors.newSingleThreadExecutor();
    private final ExecutorService chargeWriter = Executors.newSingleThreadExecutor();
    private final Object lock = new Object();

    private Settings settings; // replaced, never modified, under lock
    private final Status status = new Status();
    private String sentControlLine = ""; // last line broadcast; used on controlWriter only
    private PowerManager.WakeLock wakeLock;
    private Notification.Builder notification;
    private String shownNotification = "";
    private CameraManager cameraManager;

    private volatile Socket videoSocket, audioSocket;

    // ---------------------------------------------------------------- lifecycle

    @Override
    public void onCreate() {
        super.onCreate();
        cameraManager = (CameraManager) getSystemService(CAMERA_SERVICE);
        settings = normalized(Settings.load(this));
        status.chargingEnabled = readChargingEnabled();

        notification = new Notification.Builder(this)
                .setSmallIcon(android.R.drawable.ic_menu_camera)
                .setContentIntent(PendingIntent.getActivity(this, 0, new Intent(this, MainActivity.class), 0))
                .setOngoing(true)
                .setPriority(Notification.PRIORITY_LOW);
        startForeground(1, buildNotification());

        PowerManager pm = (PowerManager) getSystemService(POWER_SERVICE);
        wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "SpareEye:stream"); // counts nested streams

        HandlerThread camThread = new HandlerThread("camera");
        camThread.start();
        camHandler = new Handler(camThread.getLooper());
        cameraManager.registerAvailabilityCallback(availability, camHandler);

        serve(VIDEO_PORT, "video", s -> stream(s, "video", this::runVideo));
        serve(AUDIO_PORT, "audio", s -> stream(s, "audio", this::runAudio));
        serve(CONTROL_PORT, "control", s -> new Thread(() -> runControl(s), "control-client").start());
        registerReceiver(batteryReceiver, new IntentFilter(Intent.ACTION_BATTERY_CHANGED));
    }

    @Override
    public IBinder onBind(Intent intent) {
        return binder;
    }

    // ---------------------------------------------------------------- API for the app screen

    void addListener(Listener l) {
        listeners.add(l);
    }

    void removeListener(Listener l) {
        listeners.remove(l);
    }

    Settings settings() {
        synchronized (lock) {
            return settings.copy();
        }
    }

    Status status() {
        synchronized (lock) {
            return status.copy();
        }
    }

    /** Applies new settings: restarts whatever they affect and tells the PC. */
    void updateSettings(Settings next) {
        next = normalized(next);
        Settings prev;
        boolean videoChanged;
        synchronized (lock) {
            if (next.equals(settings)) return;
            prev = settings;
            // Manual focus starts where the lens is, unless the same change sets the distance.
            float lens = lensDiopters;
            if (next.focus.equals("manual") && !prev.focus.equals("manual") && next.focusPos == prev.focusPos && lens >= 0)
                next.focusPos = focusPos(facts(next.camera), lens);
            settings = next;
            videoChanged = !videoLine(prev).equals(videoLine(next));
            if (videoChanged) status.cameraError = null; // try the camera again with the new settings
        }
        next.save(this);
        if (videoChanged) closeQuietly(videoSocket); // the PC reconnects for the new stream
        if (prev.micOn != next.micOn || !prev.micMode.equals(next.micMode)) closeQuietly(audioSocket);
        if (prev.chargeLimit != next.chargeLimit || prev.chargeStop != next.chargeStop) applyChargeLimit();
        camHandler.post(this::updateCamera);
        changed();
    }

    /** With locked focus: scans for focus once and holds it. */
    void refocus() {
        camHandler.post(() -> {
            Session m = session;
            if (m == null || !m.wantAfLock) return;
            m.afLocked = true;
            m.afScan = true;
            applyControls(m);
            trigger(m, CaptureRequest.CONTROL_AF_TRIGGER_START);
        });
    }

    // ---------------------------------------------------------------- status

    private void updateStatus(Runnable r) {
        synchronized (lock) {
            r.run();
        }
        changed();
    }

    private String cameraError() {
        synchronized (lock) {
            return status.cameraError;
        }
    }

    /** Coalesces bursts of changes into one update of the notification, the app screen and the PC. */
    private void changed() {
        main.removeCallbacks(publish);
        main.post(publish);
    }

    private final Runnable publish = () -> {
        Notification n = buildNotification();
        String shown = n.extras.getCharSequence(Notification.EXTRA_TITLE) + "\n" + n.extras.getCharSequence(Notification.EXTRA_TEXT);
        if (!shown.equals(shownNotification)) {
            shownNotification = shown;
            ((NotificationManager) getSystemService(NOTIFICATION_SERVICE)).notify(1, n);
        }
        for (Listener l : listeners) l.onChanged();
        broadcastSettings();
    };

    private Notification buildNotification() {
        Status s = status();
        Settings st = settings();
        return notification
                .setContentTitle("Camera: " + cameraText(s, st) + " · Mic: " + micText(s, st))
                .setContentText((s.pcConnections > 0 ? "" : "PC not connected · ") + "Battery " + batteryText(s, st))
                .build();
    }

    static String pcText(Status s) {
        return s.pcConnections > 0 ? "Connected" : "Not connected";
    }

    static String cameraText(Status s, Settings st) {
        if (!st.cameraOn) return "Off";
        if (s.cameraError != null) return s.cameraError;
        return s.cameraStreaming ? "In use by the PC (" + (st.camera == 0 ? "back" : "front") + ")" : "Ready";
    }

    static String micText(Status s, Settings st) {
        return !st.micOn ? "Off" : s.micStreaming ? "In use by the PC" : "Ready";
    }

    static String batteryText(Status s, Settings st) {
        if (s.batteryPct < 0) return "unknown";
        StringBuilder b = new StringBuilder(s.batteryPct + "% · ");
        if (!s.plugged) b.append("on battery");
        else if (Boolean.FALSE.equals(s.chargingEnabled)) b.append("charging paused at ").append(st.chargeStop).append("% limit");
        else {
            b.append("charging");
            if (st.chargeLimit) b.append(", stops at ").append(st.chargeStop).append("%");
        }
        if (s.chargeError != null) b.append(" · charge limit not working");
        return b.toString();
    }

    private static void closeQuietly(Socket s) {
        if (s == null) return;
        try {
            s.close();
        } catch (IOException ignored) {
        }
    }

    // ---------------------------------------------------------------- servers

    private void serve(int port, String name, Client client) {
        new Thread(() -> {
            ServerSocket server;
            try {
                server = new ServerSocket();
                server.setReuseAddress(true);
                server.bind(new InetSocketAddress(InetAddress.getByName("127.0.0.1"), port));
            } catch (IOException e) {
                Log.e(TAG, "cannot listen on " + port, e);
                return;
            }
            while (true) {
                try {
                    Socket s = server.accept();
                    s.setTcpNoDelay(true);
                    client.serve(s);
                } catch (Exception e) {
                    Log.e(TAG, name + ": accept failed", e);
                }
            }
        }, name + "-server").start();
    }

    /** Runs one stream connection to its end, then closes it. */
    private static void stream(Socket s, String name, Client client) {
        try {
            client.serve(s);
        } catch (Exception e) {
            Log.i(TAG, name + " stream ended: " + e);
        } finally {
            closeQuietly(s);
        }
    }

    // ---------------------------------------------------------------- control

    private void runControl(Socket s) {
        controlClients.add(s);
        updateStatus(() -> status.pcConnections++);
        try {
            sendLine(s, controlLine());
            BufferedReader in = new BufferedReader(new InputStreamReader(s.getInputStream(), StandardCharsets.UTF_8));
            String line;
            while ((line = in.readLine()) != null) {
                if (line.equals("refocus")) refocus();
                else if (line.startsWith("set ")) updateSettings(settings().with(line.substring(4)));
            }
        } catch (IOException ignored) {
        } finally {
            controlClients.remove(s);
            closeQuietly(s);
            updateStatus(() -> status.pcConnections--);
        }
    }

    /**
     * Everything the PC follows: the settings, a camera error, the phone's name, and what the
     * selected camera can do (its sizes with their frame rates, and its focus and lock controls).
     */
    private String controlLine() {
        Settings s;
        String error, chargeError;
        synchronized (lock) {
            s = settings;
            error = status.cameraError;
            chargeError = status.chargeError;
        }
        CameraFacts f = facts(s.camera);
        StringBuilder modes = new StringBuilder();
        for (Mode m : f.modes) {
            modes.append(modes.length() == 0 ? "" : ",").append(m.width).append('x').append(m.height);
            for (int i = 0; i < m.fps.length; i++) modes.append(i == 0 ? ':' : '.').append(m.fps[i]);
        }
        return "settings " + s.toLine() + " camerr=" + Uri.encode(error == null ? "" : error)
                + " chargeerr=" + Uri.encode(chargeError == null ? "" : chargeError)
                + " name=" + Uri.encode(deviceName()) + " modes=" + modes
                + " hasaf=" + (f.autoFocus ? 1 : 0) + " hasmf=" + (f.manualFocus ? 1 : 0)
                + " hasaelock=" + (f.aeLock ? 1 : 0) + " hasawblock=" + (f.awbLock ? 1 : 0)
                + " maxzoom=" + f.maxZoom + " minfocus=" + f.minFocus + "\n";
    }

    /** The phone's own name: its Bluetooth name (user-editable), else the device name or model. */
    private String deviceName() {
        String n = android.provider.Settings.Secure.getString(getContentResolver(), "bluetooth_name");
        if (n == null || n.trim().isEmpty())
            n = android.provider.Settings.Global.getString(getContentResolver(), "device_name");
        if (n == null || n.trim().isEmpty()) n = Build.MANUFACTURER + " " + Build.MODEL;
        return n.trim();
    }

    private static void sendLine(Socket s, String line) throws IOException {
        OutputStream out = s.getOutputStream();
        out.write(line.getBytes(StandardCharsets.UTF_8));
        out.flush();
    }

    private void broadcastSettings() {
        controlWriter.execute(() -> {
            String line = controlLine();
            if (line.equals(sentControlLine)) return;
            sentControlLine = line;
            for (Socket s : controlClients) {
                try {
                    sendLine(s, line);
                } catch (IOException e) {
                    closeQuietly(s);
                }
            }
        });
    }

    // ---------------------------------------------------------------- camera facts

    /** A video size the camera can stream and the encoder can encode, with its frame rates. */
    static final class Mode {
        final int width, height;
        final int[] fps; // ascending

        Mode(int width, int height, int[] fps) {
            this.width = width;
            this.height = height;
            this.fps = fps;
        }

        static Mode find(List<Mode> modes, int width, int height) {
            for (Mode m : modes) if (m.width == width && m.height == height) return m;
            return null;
        }
    }

    /** What the phone reports about one camera; read once. */
    static final class CameraFacts {
        String id;
        int sensorOrientation;
        boolean front;
        List<Mode> modes = new ArrayList<>(); // largest first
        Size[] previewSizes = new Size[0];
        boolean autoFocus;     // continuous focus, which can be locked
        boolean manualFocus;   // the lens can be set to a distance
        float minFocus;        // nearest focus distance, in diopters (0 = fixed focus)
        boolean aeLock, awbLock;
        int maxZoom = 10;      // digital zoom, in tenths
        Rect sensorArea;       // the sensor's active area, which zoom crops
    }

    private final Map<Integer, CameraFacts> factsCache = new HashMap<>();

    CameraFacts facts(int cameraIndex) {
        synchronized (factsCache) {
            CameraFacts f = factsCache.get(cameraIndex);
            if (f != null) return f;
            f = new CameraFacts();
            try {
                String[] ids = cameraManager.getCameraIdList();
                f.id = ids[Math.min(Math.max(cameraIndex, 0), ids.length - 1)];
                CameraCharacteristics ch = cameraManager.getCameraCharacteristics(f.id);
                Integer o = ch.get(CameraCharacteristics.SENSOR_ORIENTATION);
                f.sensorOrientation = o == null ? 0 : o;
                Integer facing = ch.get(CameraCharacteristics.LENS_FACING);
                f.front = facing != null && facing == CameraCharacteristics.LENS_FACING_FRONT;
                StreamConfigurationMap map = ch.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP);
                f.previewSizes = map.getOutputSizes(SurfaceTexture.class);
                f.modes = readModes(ch, map);
                Float near = ch.get(CameraCharacteristics.LENS_INFO_MINIMUM_FOCUS_DISTANCE);
                f.minFocus = near == null ? 0 : near;
                f.autoFocus = f.minFocus > 0 && contains(ch.get(CameraCharacteristics.CONTROL_AF_AVAILABLE_MODES),
                        CameraCharacteristics.CONTROL_AF_MODE_CONTINUOUS_VIDEO);
                f.manualFocus = f.minFocus > 0 && contains(ch.get(CameraCharacteristics.REQUEST_AVAILABLE_CAPABILITIES),
                        CameraCharacteristics.REQUEST_AVAILABLE_CAPABILITIES_MANUAL_SENSOR);
                f.aeLock = Boolean.TRUE.equals(ch.get(CameraCharacteristics.CONTROL_AE_LOCK_AVAILABLE));
                f.awbLock = Boolean.TRUE.equals(ch.get(CameraCharacteristics.CONTROL_AWB_LOCK_AVAILABLE));
                Float zoom = ch.get(CameraCharacteristics.SCALER_AVAILABLE_MAX_DIGITAL_ZOOM);
                f.sensorArea = ch.get(CameraCharacteristics.SENSOR_INFO_ACTIVE_ARRAY_SIZE);
                if (zoom != null && f.sensorArea != null) f.maxZoom = Math.max(10, (int) (zoom * 10));
                factsCache.put(cameraIndex, f); // only a complete read is kept
            } catch (Exception e) {
                Log.e(TAG, "cannot read camera " + cameraIndex, e);
            }
            return f;
        }
    }

    List<Mode> modes(int cameraIndex) {
        return facts(cameraIndex).modes;
    }

    private static List<Mode> readModes(CameraCharacteristics ch, StreamConfigurationMap map) {
        MediaCodecInfo.VideoCapabilities enc = avcEncoderCapabilities();
        // fixed frame rates the auto-exposure can hold (ranges like [30, 30])
        TreeSet<Integer> rates = new TreeSet<>();
        for (Range<Integer> r : ch.get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES))
            if (r.getLower().equals(r.getUpper())) rates.add(r.getUpper());
        List<Mode> out = new ArrayList<>();
        Set<Size> seen = new HashSet<>();
        for (Size sz : map.getOutputSizes(MediaCodec.class)) {
            int w = sz.getWidth(), h = sz.getHeight();
            if (w < 640 || !seen.add(sz)) continue;
            long minNs = map.getOutputMinFrameDuration(MediaCodec.class, sz);
            List<Integer> ok = new ArrayList<>();
            for (int f : rates) {
                boolean cameraOk = minNs <= 0 || f <= 1e9 / minNs + 0.5;
                boolean encoderOk = enc == null || enc.areSizeAndRateSupported(w, h, f);
                if (cameraOk && encoderOk) ok.add(f);
            }
            if (ok.isEmpty()) continue;
            int[] fps = new int[ok.size()];
            for (int i = 0; i < fps.length; i++) fps[i] = ok.get(i);
            out.add(new Mode(w, h, fps));
        }
        Collections.sort(out, (a, b) -> Integer.compare(b.width * b.height, a.width * a.height));
        return out;
    }

    private static boolean contains(int[] values, int v) {
        if (values != null) for (int x : values) if (x == v) return true;
        return false;
    }

    /**
     * The lens setting, in diopters, for a manual focus position (0 far to 100 nearest). Squared, so
     * the usual webcam distances (0.3-2 m) get most of the range: 1 m is about 35 on this phone.
     */
    static float diopters(CameraFacts f, int pos) {
        return f.minFocus * pos * pos / 10000f;
    }

    /** The focus distance a position stands for, as text: "∞", "1.2 m", "35 cm" (approximate). */
    static String distanceText(CameraFacts f, int pos) {
        float d = diopters(f, pos);
        if (d < 0.05f) return "\u221E";
        float m = 1 / d;
        return m >= 1 ? String.format(java.util.Locale.ROOT, "%.1f m", m) : Math.round(m * 100) + " cm";
    }

    /**
     * Zoom (in tenths) for a slider position 0-100, and back. Logarithmic, so each step enlarges by
     * the same factor and the sharp low range is not crowded.
     */
    static int zoomFor(int maxZoom, int pos) {
        return (int) Math.round(10 * Math.pow(maxZoom / 10.0, pos / 100.0));
    }

    static int zoomPos(int maxZoom, int zoom) {
        return maxZoom <= 10 ? 0 : (int) Math.round(100 * Math.log(zoom / 10.0) / Math.log(maxZoom / 10.0));
    }

    static String zoomText(int zoom) {
        return zoom / 10 + "." + zoom % 10 + "\u00D7";
    }

    static int focusPos(CameraFacts f, float diopters) {
        if (f.minFocus <= 0) return 0;
        return Math.round(100 * (float) Math.sqrt(Math.max(0, Math.min(1, diopters / f.minFocus))));
    }

    private static MediaCodecInfo.VideoCapabilities avcEncoderCapabilities() {
        for (MediaCodecInfo info : new MediaCodecList(MediaCodecList.REGULAR_CODECS).getCodecInfos()) {
            if (!info.isEncoder()) continue;
            for (String type : info.getSupportedTypes())
                if (type.equalsIgnoreCase("video/avc")) return info.getCapabilitiesForType(type).getVideoCapabilities();
        }
        return null;
    }

    /**
     * Makes size and frame rate valid for the selected camera: keeps them if supported, otherwise
     * takes the largest supported size no bigger than the requested one (same shape preferred)
     * and the highest supported frame rate no higher than the requested one.
     */
    Settings normalized(Settings in) {
        Settings s = in.copy();
        List<Mode> ms = modes(s.camera);
        s.zoom = Math.min(s.zoom, facts(s.camera).maxZoom);
        if (ms.isEmpty()) return s;
        Mode pick = null;
        long want = (long) s.width * s.height;
        for (int pass = 0; pass < 2 && pick == null; pass++) // sizes are largest first
            for (Mode m : ms) {
                boolean sameShape = (long) m.width * s.height == (long) m.height * s.width;
                if ((pass == 1 || sameShape) && (long) m.width * m.height <= want) {
                    pick = m;
                    break;
                }
            }
        if (pick == null) pick = ms.get(ms.size() - 1);
        s.width = pick.width;
        s.height = pick.height;
        int fps = pick.fps[0];
        for (int f : pick.fps) if (f <= s.fps) fps = f;
        s.fps = fps;
        return s;
    }

    /** The app preview's buffer: the stream's shape at no more than PREVIEW_MAX_WIDTH, to keep the camera's load low. */
    private static Size previewSize(CameraFacts f, int w, int h) {
        Size best = null;
        for (Size p : f.previewSizes)
            if (p.getWidth() <= PREVIEW_MAX_WIDTH && (long) p.getWidth() * h == (long) p.getHeight() * w
                    && (best == null || p.getWidth() > best.getWidth())) best = p;
        return best != null ? best : new Size(w, h);
    }

    // ---------------------------------------------------------------- camera

    // Camera state, touched only on camThread. The camera is open while it is switched on and the
    // PC stream or the app preview wants it; a change of outputs only replaces the capture session.
    private Handler camHandler;
    private CameraDevice device;
    private int deviceIndex = -1;
    private boolean cameraBusy;          // an open or close is in progress; its callback continues
    private boolean retryWhenAvailable;  // the camera was taken by another app
    private boolean streamWanted;        // a PC video connection is starting or running
    private Surface encoderSurface, previewSurface;
    private SurfaceTexture previewTexture;
    private Session session;             // the capture session last requested
    private volatile float lensDiopters = -1; // where the lens is, from the last frame; -1 unknown

    /**
     * One capture session: its outputs, what to run once it no longer writes to them, and its focus
     * and lock state. Locks are set once the camera settles after the session starts.
     */
    private static final class Session {
        final List<Surface> targets;
        final int fps;
        final List<Runnable> onFinished = new ArrayList<>();
        CameraCaptureSession capture;
        boolean finished;
        CaptureRequest.Builder request;      // the repeating request, once configured
        String applied = "";                 // the controls it was last sent with
        boolean wantAfLock, wantAeLock, wantAwbLock;
        boolean afLocked, aeLocked, awbLocked;
        boolean afScan;                      // the focus lock comes from a scan (Refocus), in auto mode
        long settleStart;                    // when the camera began settling for a lock

        Session(List<Surface> targets, int fps) {
            this.targets = targets;
            this.fps = fps;
        }

        void finish() {
            if (finished) return;
            finished = true;
            for (Runnable r : onFinished) r.run();
            onFinished.clear();
        }
    }

    /** Shows the camera in the app screen's preview. */
    void attachPreview(SurfaceTexture texture) {
        camHandler.post(() -> {
            if (texture == previewTexture) return;
            if (previewSurface != null) previewSurface.release();
            previewTexture = texture;
            previewSurface = new Surface(texture);
            updateCamera();
        });
    }

    /** Stops the preview; `released` runs once the camera no longer draws into it. */
    void detachPreview(Runnable released) {
        camHandler.post(() -> {
            Surface s = previewSurface;
            previewSurface = null;
            previewTexture = null;
            detach(s, () -> {
                if (s != null) s.release();
                released.run();
            });
        });
    }

    /** Takes an output away from the camera; `done` runs once the camera no longer writes to it. */
    private void detach(Surface surface, Runnable done) {
        if (surface != null && session != null && !session.finished && session.targets.contains(surface))
            session.onFinished.add(done);
        else
            done.run();
        updateCamera();
    }

    /** Brings the camera to the state the settings and its users want. Runs on camThread. */
    private void updateCamera() {
        if (cameraBusy) return;
        Settings s = settings();
        boolean want = s.cameraOn && cameraError() == null && (streamWanted || previewSurface != null);
        if (device != null && (!want || deviceIndex != s.camera)) {
            cameraBusy = true;
            device.close(); // onClosed continues
            return;
        }
        if (!want) return;
        if (device == null) {
            openCamera(s.camera);
            return;
        }
        List<Surface> targets = new ArrayList<>();
        if (encoderSurface != null) targets.add(encoderSurface);
        if (previewSurface != null) targets.add(previewSurface);
        if (session != null && !session.finished && session.targets.equals(targets) && session.fps == s.fps) {
            applyControls(session);
            return;
        }
        Session old = session;
        session = null;
        if (targets.isEmpty()) { // the encoder is still being set up: keep the camera open, idle
            if (old != null && old.capture != null) old.capture.close();
            return;
        }
        startSession(s, targets); // replaces (and closes) the previous session
    }

    private void openCamera(int index) {
        cameraBusy = true;
        try {
            cameraManager.openCamera(facts(index).id, new CameraDevice.StateCallback() {
                @Override
                public void onOpened(CameraDevice cam) {
                    cameraBusy = false;
                    device = cam;
                    deviceIndex = index;
                    updateCamera();
                }

                @Override
                public void onClosed(CameraDevice cam) {
                    if (session != null) session.finish();
                    session = null;
                    if (cam == device) device = null;
                    cameraBusy = false;
                    updateCamera();
                }

                @Override
                public void onDisconnected(CameraDevice cam) {
                    lost(cam, "Camera taken by another app", true);
                }

                @Override
                public void onError(CameraDevice cam, int error) {
                    boolean inUse = error == ERROR_CAMERA_IN_USE || error == ERROR_MAX_CAMERAS_IN_USE;
                    lost(cam, inUse ? "Camera in use by another app" : "Camera error " + error, inUse);
                }

                private void lost(CameraDevice cam, String why, boolean retry) {
                    retryWhenAvailable = retry;
                    if (cam == device) device = null;
                    cameraBusy = true; // until onClosed, so a new open never overlaps this one
                    cam.close();
                    cameraFailed(why, null);
                }
            }, camHandler);
        } catch (Exception e) {
            cameraBusy = false;
            cameraFailed("Camera unavailable", e);
        }
    }

    private void startSession(Settings s, List<Surface> targets) {
        Session mine = new Session(targets, s.fps);
        mine.settleStart = SystemClock.elapsedRealtime();
        session = mine;
        boolean record = encoderSurface != null;
        if (previewTexture != null) {
            Size p = previewSize(facts(s.camera), s.width, s.height);
            previewTexture.setDefaultBufferSize(p.getWidth(), p.getHeight());
        }
        try {
            device.createCaptureSession(targets, new CameraCaptureSession.StateCallback() {
                @Override
                public void onConfigured(CameraCaptureSession capture) {
                    mine.capture = capture;
                    if (mine != session) { // replaced while it was being set up
                        capture.close();
                        return;
                    }
                    try {
                        CaptureRequest.Builder b = capture.getDevice().createCaptureRequest(
                                record ? CameraDevice.TEMPLATE_RECORD : CameraDevice.TEMPLATE_PREVIEW);
                        for (Surface t : targets) b.addTarget(t);
                        b.set(CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE, Range.create(s.fps, s.fps));
                        mine.request = b;
                        applyControls(mine);
                    } catch (Exception e) {
                        cameraFailed("Camera could not start", e);
                    }
                }

                @Override
                public void onConfigureFailed(CameraCaptureSession capture) {
                    mine.finish();
                    if (mine == session) cameraFailed("Camera could not start", null);
                }

                @Override
                public void onClosed(CameraCaptureSession capture) {
                    mine.finish();
                }
            }, camHandler);
        } catch (Exception e) {
            mine.finish();
            cameraFailed("Camera could not start", e);
        }
    }

    /** Brings the session's focus and locks to the settings. Locks wait until the camera settles (see onFrame). */
    private void applyControls(Session m) {
        if (m.request == null || m.finished) return;
        Settings s = settings();
        CameraFacts f = facts(deviceIndex);
        boolean manual = f.manualFocus && s.focus.equals("manual");
        boolean afLock = f.autoFocus && s.focus.equals("lock");
        if (afLock && !m.wantAfLock || s.aeLock && !m.wantAeLock || s.awbLock && !m.wantAwbLock)
            m.settleStart = SystemClock.elapsedRealtime();
        // A focus lock holds until cancelled, even across a change of focus mode (seen on this phone).
        boolean unlock = !afLock && m.afLocked && !manual;
        if (!afLock) m.afLocked = m.afScan = false;
        m.wantAfLock = afLock;
        m.wantAeLock = s.aeLock && f.aeLock;
        m.wantAwbLock = s.awbLock && f.awbLock;
        if (!m.wantAeLock) m.aeLocked = false;
        if (!m.wantAwbLock) m.awbLocked = false;

        int zoom = Math.min(s.zoom, f.maxZoom);
        String controls = (manual ? "manual " + s.focusPos : !f.autoFocus ? "fixed" : m.afScan ? "scan" : "continuous")
                + " ae=" + m.aeLocked + " awb=" + m.awbLocked + " zoom=" + zoom;
        if (!controls.equals(m.applied)) {
            m.applied = controls;
            repeat(m, f, manual ? s.focusPos : -1, zoom);
        }
        if (unlock) trigger(m, CaptureRequest.CONTROL_AF_TRIGGER_CANCEL);
    }

    /**
     * Sends the session's repeating request; `manualPos` is the manual focus position, or -1. Zoom
     * crops the middle of the sensor (this camera can only zoom into the centre).
     */
    private void repeat(Session m, CameraFacts f, int manualPos, int zoom) {
        CaptureRequest.Builder b = m.request;
        if (f.sensorArea != null) {
            int w = f.sensorArea.width() * 10 / zoom, h = f.sensorArea.height() * 10 / zoom;
            int left = (f.sensorArea.width() - w) / 2, top = (f.sensorArea.height() - h) / 2;
            b.set(CaptureRequest.SCALER_CROP_REGION, new Rect(left, top, left + w, top + h));
        }
        if (manualPos >= 0) {
            b.set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_OFF);
            b.set(CaptureRequest.LENS_FOCUS_DISTANCE, diopters(f, manualPos));
        } else if (f.autoFocus) {
            b.set(CaptureRequest.CONTROL_AF_MODE, m.afScan
                    ? CaptureRequest.CONTROL_AF_MODE_AUTO : CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO);
        }
        b.set(CaptureRequest.CONTROL_AE_LOCK, m.aeLocked);
        b.set(CaptureRequest.CONTROL_AWB_LOCK, m.awbLocked);
        try {
            m.capture.setRepeatingRequest(b.build(), new CameraCaptureSession.CaptureCallback() {
                @Override
                public void onCaptureCompleted(CameraCaptureSession c, CaptureRequest r, TotalCaptureResult result) {
                    onFrame(m, result);
                }
            }, camHandler);
        } catch (Exception e) {
            Log.e(TAG, "camera controls not applied", e);
        }
    }

    /** Follows the lens, and sets each wanted lock once the camera has settled (or SETTLE_MS passed). */
    private void onFrame(Session m, TotalCaptureResult r) {
        if (m != session) return;
        Float lens = r.get(CaptureResult.LENS_FOCUS_DISTANCE);
        if (lens != null) lensDiopters = lens;
        boolean late = SystemClock.elapsedRealtime() - m.settleStart > SETTLE_MS;
        if (m.wantAfLock && !m.afLocked) {
            Integer st = r.get(CaptureResult.CONTROL_AF_STATE);
            if (late || st != null && (st == CaptureResult.CONTROL_AF_STATE_PASSIVE_FOCUSED
                    || st == CaptureResult.CONTROL_AF_STATE_PASSIVE_UNFOCUSED)) {
                m.afLocked = true;
                trigger(m, CaptureRequest.CONTROL_AF_TRIGGER_START); // holds the lens where it is
            }
        }
        boolean changed = false;
        if (m.wantAeLock && !m.aeLocked) {
            Integer st = r.get(CaptureResult.CONTROL_AE_STATE);
            changed = m.aeLocked = late || st != null && (st == CaptureResult.CONTROL_AE_STATE_CONVERGED
                    || st == CaptureResult.CONTROL_AE_STATE_FLASH_REQUIRED); // converged, but dim
        }
        if (m.wantAwbLock && !m.awbLocked) {
            Integer st = r.get(CaptureResult.CONTROL_AWB_STATE);
            m.awbLocked = late || st != null && st == CaptureResult.CONTROL_AWB_STATE_CONVERGED;
            changed |= m.awbLocked;
        }
        if (changed) applyControls(m);
    }

    /**
     * Sends one frame's request with a focus trigger. Start: continuous focus locks where it is; auto
     * focus scans, then locks. Cancel: continuous focus resumes.
     */
    private void trigger(Session m, int trigger) {
        if (m.request == null || m.finished) return;
        try {
            m.request.set(CaptureRequest.CONTROL_AF_TRIGGER, trigger);
            m.capture.capture(m.request.build(), null, camHandler);
        } catch (Exception e) {
            Log.e(TAG, "focus trigger failed", e);
        } finally {
            m.request.set(CaptureRequest.CONTROL_AF_TRIGGER, CaptureRequest.CONTROL_AF_TRIGGER_IDLE);
        }
    }

    /** Stops trying until the settings change or, when another app had it, the camera is free again. */
    private void cameraFailed(String what, Exception e) {
        Log.e(TAG, what, e);
        updateStatus(() -> status.cameraError = what);
        closeQuietly(videoSocket);
        camHandler.post(this::updateCamera);
    }

    private final CameraManager.AvailabilityCallback availability = new CameraManager.AvailabilityCallback() {
        @Override
        public void onCameraAvailable(String id) {
            if (!retryWhenAvailable || !id.equals(facts(settings().camera).id)) return;
            retryWhenAvailable = false;
            updateStatus(() -> status.cameraError = null);
            updateCamera();
        }
    };

    // ---------------------------------------------------------------- video

    /** What the PC needs to show the stream; a change ends the stream. Empty while the camera is off. */
    private static String videoLine(Settings s) {
        return !s.cameraOn ? "" : "video cam=" + s.camera + " w=" + s.width + " h=" + s.height + " fps=" + s.fps
                + " rotate=" + s.rotation + " mirror=" + (s.mirror ? 1 : 0) + "\n";
    }

    /** About 8 Mbit/s for 1080p at 30 fps, scaled by pixels per second (1-40 Mbit/s). */
    static int bitrateFor(int w, int h, int fps) {
        double bps = 8e6 * ((double) w * h * fps) / (1920.0 * 1080 * 30);
        return (int) Math.max(1e6, Math.min(40e6, bps));
    }

    private void runVideo(Socket socket) throws Exception {
        Settings s = settings();
        if (!s.cameraOn || cameraError() != null) return;
        OutputStream out = socket.getOutputStream();
        sendLine(socket, videoLine(s));
        MediaCodec enc = MediaCodec.createEncoderByType("video/avc");
        HandlerThread codecThread = new HandlerThread("codec");
        codecThread.start();
        videoSocket = socket;
        camHandler.post(() -> {
            streamWanted = true; // the camera opens while the encoder is set up
            updateCamera();
        });
        Surface input = null;
        wakeLock.acquire();
        try {
            MediaFormat f = MediaFormat.createVideoFormat("video/avc", s.width, s.height);
            f.setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface);
            f.setInteger(MediaFormat.KEY_BIT_RATE, bitrateFor(s.width, s.height, s.fps));
            f.setInteger(MediaFormat.KEY_FRAME_RATE, s.fps);
            // Each connection starts with a keyframe and TCP loses nothing, so periodic keyframes
            // would only add bitrate spikes.
            f.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 60);
            f.setInteger(MediaFormat.KEY_PRIORITY, 0);
            f.setInteger(MediaFormat.KEY_PROFILE, MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline);
            f.setInteger(MediaFormat.KEY_LEVEL, (long) s.width * s.height > 1920 * 1088
                    ? MediaCodecInfo.CodecProfileLevel.AVCLevel51 : MediaCodecInfo.CodecProfileLevel.AVCLevel41);
            enc.setCallback(new MediaCodec.Callback() {
                byte[] chunk = new byte[0];
                boolean announced;

                @Override
                public void onInputBufferAvailable(MediaCodec codec, int index) {
                }

                @Override
                public void onOutputBufferAvailable(MediaCodec codec, int index, MediaCodec.BufferInfo bi) {
                    try {
                        if (bi.size > 0) {
                            ByteBuffer b = codec.getOutputBuffer(index);
                            b.position(bi.offset);
                            b.limit(bi.offset + bi.size);
                            if (chunk.length < bi.size) chunk = new byte[bi.size];
                            b.get(chunk, 0, bi.size);
                            out.write(chunk, 0, bi.size);
                            if (!announced && (bi.flags & MediaCodec.BUFFER_FLAG_CODEC_CONFIG) == 0) {
                                announced = true;
                                updateStatus(() -> status.cameraStreaming = true);
                            }
                        }
                        codec.releaseOutputBuffer(index, false);
                    } catch (Exception e) {
                        closeQuietly(socket);
                    }
                }

                @Override
                public void onError(MediaCodec codec, MediaCodec.CodecException e) {
                    Log.e(TAG, "encoder error", e);
                    closeQuietly(socket);
                }

                @Override
                public void onOutputFormatChanged(MediaCodec codec, MediaFormat format) {
                }
            }, new Handler(codecThread.getLooper()));
            enc.configure(f, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
            Surface surface = enc.createInputSurface();
            input = surface;
            enc.start();
            camHandler.post(() -> {
                encoderSurface = surface;
                updateCamera();
            });
            Log.i(TAG, "video started: " + s.width + "x" + s.height + "@" + s.fps);
            InputStream in = socket.getInputStream();
            //noinspection StatementWithEmptyBody
            while (in.read() >= 0) { // the PC sends nothing; this ends when either side closes
            }
        } finally {
            videoSocket = null;
            CountDownLatch stopped = new CountDownLatch(1);
            Surface surface = input;
            camHandler.post(() -> {
                streamWanted = false;
                encoderSurface = null;
                detach(surface, stopped::countDown);
            });
            stopped.await(3, TimeUnit.SECONDS); // the encoder may only stop once the camera stops feeding it
            try {
                enc.stop();
            } catch (Exception ignored) {
            }
            enc.release();
            if (input != null) input.release();
            codecThread.quitSafely();
            updateStatus(() -> status.cameraStreaming = false);
            wakeLock.release();
        }
    }

    // ---------------------------------------------------------------- audio

    private void runAudio(Socket socket) throws IOException {
        Settings s = settings();
        if (!s.micOn) return;
        int source = MediaRecorder.AudioSource.MIC;
        if (s.micMode.equals("raw")) source = MediaRecorder.AudioSource.VOICE_RECOGNITION;
        else if (s.micMode.equals("camcorder")) source = MediaRecorder.AudioSource.CAMCORDER;

        int min = AudioRecord.getMinBufferSize(AUDIO_RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT);
        AudioRecord rec = new AudioRecord(source, AUDIO_RATE, AudioFormat.CHANNEL_IN_MONO,
                AudioFormat.ENCODING_PCM_16BIT, Math.max(min, AUDIO_RATE / 10 * 2));
        if (rec.getState() != AudioRecord.STATE_INITIALIZED) {
            rec.release();
            throw new IOException("microphone unavailable");
        }
        OutputStream out = socket.getOutputStream();
        byte[] buf = new byte[AUDIO_RATE / 100 * 2]; // 10 ms
        wakeLock.acquire();
        audioSocket = socket;
        try {
            rec.startRecording();
            updateStatus(() -> status.micStreaming = true);
            Log.i(TAG, "audio started: " + s.micMode);
            while (true) {
                int n = rec.read(buf, 0, buf.length);
                if (n < 0) throw new IOException("AudioRecord.read " + n);
                out.write(buf, 0, n);
            }
        } finally {
            audioSocket = null;
            rec.stop();
            rec.release();
            updateStatus(() -> status.micStreaming = false);
            wakeLock.release();
        }
    }

    // ---------------------------------------------------------------- battery

    private final BroadcastReceiver batteryReceiver = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            int level = intent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1);
            int scale = intent.getIntExtra(BatteryManager.EXTRA_SCALE, 100);
            boolean plugged = intent.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) != 0;
            int pct = level < 0 ? -1 : level * 100 / scale;
            synchronized (lock) {
                if (pct == status.batteryPct && plugged == status.plugged) return;
                status.batteryPct = pct;
                status.plugged = plugged;
            }
            applyChargeLimit();
            changed();
        }
    };

    /**
     * Switches charging to match the limit. The kernel's switch is read each time, so the limit holds whoever
     * else writes it. Runs on each battery change, settings change and when the app is opened, so a fix (such
     * as granting root) takes effect without a restart.
     */
    void applyChargeLimit() {
        chargeWriter.execute(() -> {
            Settings s;
            int pct;
            synchronized (lock) {
                s = settings;
                pct = status.batteryPct;
            }
            if (pct < 0) return;
            Boolean current = readChargingEnabled();
            boolean want;
            if (!s.chargeLimit) want = true;
            else if (pct >= s.chargeStop) want = false;
            else if (pct <= s.chargeStop - CHARGE_HYSTERESIS) want = true;
            else want = current == null || current;
            String error;
            if (current != null && current == want) error = null;
            else if (current == null) error = s.chargeLimit ? CHARGE_NO_SWITCH : null; // nothing to switch back on
            else error = setCharging(want);
            Boolean now = readChargingEnabled();
            updateStatus(() -> {
                status.chargeError = error;
                status.chargingEnabled = now;
            });
        });
    }

    private static Boolean readChargingEnabled() {
        try (BufferedReader r = new BufferedReader(new FileReader(CHARGE_CONTROL))) {
            return "1".equals(r.readLine().trim());
        } catch (Exception e) {
            return null;
        }
    }

    static final String CHARGE_NO_ROOT = "Can't switch charging: SpareEye has no root access. Allow it in Magisk > Superuser.";
    static final String CHARGE_NO_SWITCH = "Can't switch charging: this phone has no " + CHARGE_CONTROL + ".";
    static final String CHARGE_REJECTED = "Can't switch charging: the phone ignored the change to " + CHARGE_CONTROL + ".";

    /**
     * Writes the charging switch as root and reads it back. Returns why it did not switch, or null. su prints
     * the user id first, which tells a refused root request apart from a write the kernel ignored.
     */
    private static String setCharging(boolean on) {
        String uid;
        StringBuilder out = new StringBuilder();
        int exit;
        try {
            Process p = new ProcessBuilder("su", "-c", "id -u && echo " + (on ? 1 : 0) + " > " + CHARGE_CONTROL)
                    .redirectErrorStream(true)
                    .start();
            p.getOutputStream().close();
            try (BufferedReader r = new BufferedReader(new InputStreamReader(p.getInputStream()))) {
                uid = r.readLine();
                for (String line = uid; line != null; line = r.readLine()) out.append(' ').append(line.trim());
            }
            exit = p.waitFor();
        } catch (Exception e) { // no su
            Log.e(TAG, "charge control: su failed", e);
            return CHARGE_NO_ROOT;
        }
        String error;
        if (uid == null || !uid.trim().equals("0")) error = CHARGE_NO_ROOT;
        else {
            Boolean now = readChargingEnabled();
            error = now == null ? CHARGE_NO_SWITCH : now != on ? CHARGE_REJECTED : null;
        }
        Log.i(TAG, "charging " + (on ? "enabled" : "paused")
                + (error == null ? "" : " FAILED (su exit " + exit + ", output:" + out + "): " + error));
        return error;
    }
}
