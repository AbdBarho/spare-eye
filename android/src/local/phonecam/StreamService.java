package local.phonecam;

import android.app.Notification;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.graphics.SurfaceTexture;
import android.hardware.camera2.CameraCaptureSession;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraDevice;
import android.hardware.camera2.CameraManager;
import android.hardware.camera2.CaptureRequest;
import android.hardware.camera2.params.StreamConfigurationMap;
import android.media.AudioFormat;
import android.media.AudioRecord;
import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaFormat;
import android.media.MediaRecorder;
import android.os.BatteryManager;
import android.os.Binder;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.IBinder;
import android.os.Looper;
import android.os.PowerManager;
import android.util.Log;
import android.util.Range;
import android.util.Size;
import android.view.Surface;

import java.io.BufferedReader;
import java.io.FileReader;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;

/**
 * Streams the camera (H.264 Annex B) and microphone (PCM s16le mono 48 kHz) to the PC over
 * localhost TCP ports reached through `adb forward`, and applies the battery charge limit.
 *
 * Ports:
 *   27183 video  - client sends one line, then receives H.264. A 'k' byte requests a keyframe.
 *   27184 audio  - client sends one line, then receives PCM.
 *   27185 control - phone sends "settings ..." lines on connect and on every change.
 */
public class StreamService extends Service {
    static final String TAG = "PhoneCam";
    static final int VIDEO_PORT = 27183;
    static final int AUDIO_PORT = 27184;
    static final int CONTROL_PORT = 27185;
    static final int AUDIO_RATE = 48000;
    static final String CHARGE_CONTROL = "/sys/class/power_supply/battery/battery_charging_enabled";
    static final int CHARGE_HYSTERESIS = 10;

    /** Live state shown in the app and the notification. */
    static final class Status {
        int pcConnections;
        boolean cameraStreaming;
        boolean micStreaming;
        String cameraError;
        int batteryPct = -1;
        boolean plugged;
        Boolean chargingEnabled; // null = unknown
        boolean chargeControlFailed;
    }

    interface Listener {
        void onChanged();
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
    private final Object lock = new Object();

    private Settings settings;
    private final Status status = new Status();
    private PowerManager.WakeLock wakeLock;
    private int activeStreams;

    private volatile Socket videoSocket, audioSocket;

    // Camera state, touched only on camThread.
    private HandlerThread camThread;
    private Handler camHandler;
    private final Object camLock = new Object();
    private Surface encoderSurface;
    private SurfaceTexture previewTexture;
    private Surface previewSurface;
    private CameraDevice cameraDevice;
    private CountDownLatch cameraClosed;
    private volatile CountDownLatch opening;
    private int openGeneration;

    // ---------------------------------------------------------------- lifecycle

    @Override
    public void onCreate() {
        super.onCreate();
        settings = normalized(Settings.load(this));
        status.chargingEnabled = readChargingEnabled();

        startForeground(1, buildNotification());

        PowerManager pm = (PowerManager) getSystemService(POWER_SERVICE);
        wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "PhoneCam:stream");
        wakeLock.setReferenceCounted(false);

        camThread = new HandlerThread("camera");
        camThread.start();
        camHandler = new Handler(camThread.getLooper());

        serve(VIDEO_PORT, "video");
        serve(AUDIO_PORT, "audio");
        serve(CONTROL_PORT, "control");
        registerReceiver(batteryReceiver, new IntentFilter(Intent.ACTION_BATTERY_CHANGED));
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        return START_STICKY;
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
            Status s = new Status();
            s.pcConnections = status.pcConnections;
            s.cameraStreaming = status.cameraStreaming;
            s.micStreaming = status.micStreaming;
            s.cameraError = status.cameraError;
            s.batteryPct = status.batteryPct;
            s.plugged = status.plugged;
            s.chargingEnabled = status.chargingEnabled;
            s.chargeControlFailed = status.chargeControlFailed;
            return s;
        }
    }

    /** Applies new settings: restarts whatever they affect and tells the PC. */
    void updateSettings(Settings next) {
        next = normalized(next);
        Settings prev;
        synchronized (lock) {
            prev = settings;
            settings = next.copy();
            settings.save(this);
        }
        boolean cameraChanged = prev.cameraOn != next.cameraOn || prev.camera != next.camera
                || prev.width != next.width || prev.height != next.height || prev.fps != next.fps;
        if (cameraChanged) {
            synchronized (lock) {
                status.cameraError = null;
            }
            closeQuietly(videoSocket); // the PC reconnects with the new camera
            // off the UI thread: reconfiguring blocks until the old camera has closed
            new Thread(new Runnable() {
                @Override
                public void run() {
                    reconfigureCamera();
                }
            }, "reconfigure").start();
        }
        if (prev.micOn != next.micOn || !prev.micMode.equals(next.micMode)) closeQuietly(audioSocket);
        if (prev.chargeLimit != next.chargeLimit || prev.chargeStop != next.chargeStop) applyChargeLimit();
        broadcastSettings();
        changed();
    }

    /** Camera facts the app screen needs to draw the preview like the PC will show it. */
    static final class CameraInfo {
        Size size;
        int sensorOrientation;
        boolean front;
    }

    CameraInfo cameraInfo() {
        Settings s = settings();
        CameraInfo info = new CameraInfo();
        try {
            CameraManager cm = (CameraManager) getSystemService(CAMERA_SERVICE);
            CameraCharacteristics ch = cm.getCameraCharacteristics(cameraId(cm, s));
            info.size = pickSize(ch, s.width, s.height);
            Integer o = ch.get(CameraCharacteristics.SENSOR_ORIENTATION);
            info.sensorOrientation = o == null ? 0 : o;
            Integer f = ch.get(CameraCharacteristics.LENS_FACING);
            info.front = f != null && f == CameraCharacteristics.LENS_FACING_FRONT;
        } catch (Exception e) {
            info.size = new Size(s.width, s.height);
        }
        return info;
    }

    /** Sets (or clears with null) the app screen's preview. Blocks until the camera is reconfigured. */
    void setPreviewTexture(SurfaceTexture texture) {
        synchronized (camLock) {
            if (previewSurface != null) previewSurface.release();
            previewTexture = texture;
            previewSurface = texture == null ? null : new Surface(texture);
        }
        reconfigureCamera();
    }

    // ---------------------------------------------------------------- status plumbing

    private void changed() {
        main.post(new Runnable() {
            @Override
            public void run() {
                ((NotificationManager) getSystemService(NOTIFICATION_SERVICE)).notify(1, buildNotification());
                for (Listener l : listeners) l.onChanged();
            }
        });
    }

    private Notification buildNotification() {
        Status s = status();
        Settings st = settings();
        String cam = !st.cameraOn ? "Camera off" : s.cameraStreaming ? "Camera in use" : "Camera ready";
        String mic = !st.micOn ? "Mic off" : s.micStreaming ? "Mic streaming" : "Mic ready";
        String pc = s.pcConnections > 0 ? "" : " · PC not connected";
        PendingIntent open = PendingIntent.getActivity(this, 0, new Intent(this, MainActivity.class),
                PendingIntent.FLAG_UPDATE_CURRENT);
        return new Notification.Builder(this)
                .setSmallIcon(android.R.drawable.ic_menu_camera)
                .setContentTitle(cam + " · " + mic + pc)
                .setContentText(batteryText(s, st))
                .setContentIntent(open)
                .setOngoing(true)
                .setPriority(Notification.PRIORITY_LOW)
                .build();
    }

    static String batteryText(Status s, Settings st) {
        if (s.batteryPct < 0) return "Battery: unknown";
        StringBuilder b = new StringBuilder("Battery " + s.batteryPct + "% · ");
        if (!s.plugged) b.append("on battery");
        else if (Boolean.FALSE.equals(s.chargingEnabled)) b.append("charging paused at ").append(st.chargeStop).append("% limit");
        else {
            b.append("charging");
            if (st.chargeLimit) b.append(", stops at ").append(st.chargeStop).append("%");
        }
        if (s.chargeControlFailed) b.append(" · limit needs root");
        return b.toString();
    }

    private synchronized void streamStarted() {
        if (activeStreams++ == 0) wakeLock.acquire();
    }

    private synchronized void streamStopped() {
        if (--activeStreams == 0) wakeLock.release();
    }

    private static void closeQuietly(Socket s) {
        if (s == null) return;
        try {
            s.close();
        } catch (IOException ignored) {
        }
    }

    // ---------------------------------------------------------------- servers

    private void serve(final int port, final String kind) {
        new Thread(new Runnable() {
            @Override
            public void run() {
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
                    final Socket s;
                    try {
                        s = server.accept();
                        s.setTcpNoDelay(true);
                    } catch (IOException e) {
                        Log.e(TAG, "accept failed", e);
                        continue;
                    }
                    if (kind.equals("control")) {
                        // control clients are long-lived; serve each on its own thread
                        new Thread(new Runnable() {
                            @Override
                            public void run() {
                                runControl(s);
                            }
                        }, "control-client").start();
                        continue;
                    }
                    try {
                        readLine(s.getInputStream());
                        if (kind.equals("video")) runVideo(s);
                        else runAudio(s);
                    } catch (Exception e) {
                        Log.i(TAG, kind + " stream ended: " + e);
                    } finally {
                        closeQuietly(s);
                    }
                }
            }
        }, kind + "-server").start();
    }

    private static String readLine(InputStream in) throws IOException {
        StringBuilder line = new StringBuilder();
        int c;
        while ((c = in.read()) != '\n') {
            if (c < 0) throw new IOException("closed before first line");
            line.append((char) c);
        }
        return line.toString();
    }

    // ---------------------------------------------------------------- control

    private void runControl(Socket s) {
        controlClients.add(s);
        synchronized (lock) {
            status.pcConnections++;
        }
        changed();
        try {
            sendSettings(s);
            InputStream in = s.getInputStream();
            //noinspection StatementWithEmptyBody
            while (in.read() >= 0) {
            }
        } catch (IOException ignored) {
        } finally {
            controlClients.remove(s);
            closeQuietly(s);
            synchronized (lock) {
                status.pcConnections--;
            }
            changed();
        }
    }

    private String settingsLine() {
        Settings s = settings();
        Size size = cameraInfo().size;
        return "settings camon=" + (s.cameraOn ? 1 : 0) + " micon=" + (s.micOn ? 1 : 0)
                + " cam=" + s.camera + " w=" + size.getWidth() + " h=" + size.getHeight() + " fps=" + s.fps
                + " rotate=" + s.rotation + " mirror=" + (s.mirror ? 1 : 0)
                + " name=" + urlEncode(deviceName()) + "\n";
    }

    /** The phone's own name: its Bluetooth name (user-editable), else the device name or model. */
    private String deviceName() {
        String n = android.provider.Settings.Secure.getString(getContentResolver(), "bluetooth_name");
        if (n == null || n.trim().isEmpty())
            n = android.provider.Settings.Global.getString(getContentResolver(), "device_name");
        if (n == null || n.trim().isEmpty()) n = android.os.Build.MANUFACTURER + " " + android.os.Build.MODEL;
        return n.trim();
    }

    private static String urlEncode(String v) {
        try {
            return java.net.URLEncoder.encode(v, "UTF-8");
        } catch (java.io.UnsupportedEncodingException e) {
            return "Phone";
        }
    }

    private void sendSettings(Socket s) throws IOException {
        OutputStream out = s.getOutputStream();
        out.write(settingsLine().getBytes(StandardCharsets.US_ASCII));
        out.flush();
    }

    private void broadcastSettings() {
        controlWriter.execute(new Runnable() {
            @Override
            public void run() {
                for (Socket s : controlClients) {
                    try {
                        sendSettings(s);
                    } catch (IOException e) {
                        closeQuietly(s);
                    }
                }
            }
        });
    }

    // ---------------------------------------------------------------- camera

    private static String cameraId(CameraManager cm, Settings s) throws Exception {
        String[] ids = cm.getCameraIdList();
        return ids[Math.min(Math.max(s.camera, 0), ids.length - 1)];
    }

    /**
     * Closes the camera and reopens it for the current consumers (PC stream and/or preview).
     * Fully serialized: waits for any open in progress and for the old device to close, so two
     * opens never overlap (the HAL refuses that with "camera in use").
     */
    private void reconfigureCamera() {
        synchronized (camLock) {
            if (opening != null) await(opening);
            final CountDownLatch[] closed = new CountDownLatch[1];
            final CountDownLatch posted = new CountDownLatch(1);
            camHandler.post(new Runnable() {
                @Override
                public void run() {
                    openGeneration++; // late session callbacks of the old device are ignored
                    if (cameraDevice != null) {
                        closed[0] = cameraClosed;
                        cameraDevice.close();
                        cameraDevice = null;
                    }
                    posted.countDown();
                }
            });
            await(posted);
            if (closed[0] != null) await(closed[0]);
            final List<Surface> targets = new ArrayList<>();
            if (encoderSurface != null) targets.add(encoderSurface);
            if (previewSurface != null) targets.add(previewSurface);
            final Settings s = settings();
            if (!s.cameraOn || targets.isEmpty()) return;
            final SurfaceTexture preview = previewTexture;
            final boolean forEncoder = encoderSurface != null;
            final CountDownLatch done = new CountDownLatch(1);
            opening = done;
            camHandler.post(new Runnable() {
                @Override
                public void run() {
                    openCamera(s, targets, preview, forEncoder, done);
                }
            });
        }
    }

    private static void await(CountDownLatch l) {
        try {
            l.await(3, TimeUnit.SECONDS);
        } catch (InterruptedException ignored) {
        }
    }

    // Runs on camThread. `done` is released once the open has succeeded or failed.
    private void openCamera(final Settings s, final List<Surface> targets, SurfaceTexture preview,
                            final boolean forEncoder, final CountDownLatch done) {
        final int gen = openGeneration;
        try {
            CameraManager cm = (CameraManager) getSystemService(CAMERA_SERVICE);
            String id = cameraId(cm, s);
            CameraCharacteristics ch = cm.getCameraCharacteristics(id);
            Size size = pickSize(ch, s.width, s.height);
            final Range<Integer> fps = pickFpsRange(ch, s.fps);
            if (preview != null) preview.setDefaultBufferSize(size.getWidth(), size.getHeight());
            final CountDownLatch closedLatch = new CountDownLatch(1);
            cm.openCamera(id, new CameraDevice.StateCallback() {
                @Override
                public void onOpened(final CameraDevice cam) {
                    cameraDevice = cam;
                    cameraClosed = closedLatch;
                    done.countDown();
                    synchronized (lock) {
                        status.cameraError = null;
                    }
                    changed();
                    try {
                        cam.createCaptureSession(targets, new CameraCaptureSession.StateCallback() {
                            @Override
                            public void onConfigured(CameraCaptureSession session) {
                                if (gen != openGeneration) return;
                                try {
                                    CaptureRequest.Builder b = cam.createCaptureRequest(
                                            forEncoder ? CameraDevice.TEMPLATE_RECORD : CameraDevice.TEMPLATE_PREVIEW);
                                    for (Surface t : targets) b.addTarget(t);
                                    b.set(CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE, fps);
                                    b.set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO);
                                    session.setRepeatingRequest(b.build(), null, camHandler);
                                } catch (Exception e) {
                                    if (gen == openGeneration) cameraFailed("Camera could not start", e);
                                }
                            }

                            @Override
                            public void onConfigureFailed(CameraCaptureSession session) {
                                if (gen == openGeneration) cameraFailed("Camera could not start", null);
                            }
                        }, camHandler);
                    } catch (Exception e) {
                        cameraFailed("Camera could not start", e);
                    }
                }

                @Override
                public void onClosed(CameraDevice cam) {
                    closedLatch.countDown();
                }

                @Override
                public void onDisconnected(CameraDevice cam) {
                    lost(cam, "Camera taken by another app");
                }

                @Override
                public void onError(CameraDevice cam, int error) {
                    lost(cam, error == ERROR_CAMERA_IN_USE || error == ERROR_MAX_CAMERAS_IN_USE
                            ? "Camera in use by another app" : "Camera error " + error);
                }

                private void lost(CameraDevice cam, String why) {
                    boolean current = cam == cameraDevice || cameraDevice == null;
                    if (cam == cameraDevice) cameraDevice = null;
                    cam.close();
                    closedLatch.countDown();
                    done.countDown();
                    if (current && gen == openGeneration) cameraFailed(why, null);
                }
            }, camHandler);
        } catch (Exception e) {
            done.countDown();
            cameraFailed("Camera unavailable", e);
        }
    }

    private void cameraFailed(String what, Exception e) {
        Log.e(TAG, what, e);
        synchronized (lock) {
            status.cameraError = what;
        }
        closeQuietly(videoSocket);
        changed();
    }

    /** A video size the camera can stream and the encoder can encode, with its frame rates. */
    static final class Mode {
        final int width, height;
        final int[] fps; // ascending

        Mode(int width, int height, int[] fps) {
            this.width = width;
            this.height = height;
            this.fps = fps;
        }
    }

    private final java.util.Map<Integer, List<Mode>> modeCache = new java.util.HashMap<>();

    /** Sizes (largest first) and frame rates the given camera supports for video, as reported by the phone. */
    List<Mode> modes(int cameraIndex) {
        synchronized (modeCache) {
            List<Mode> cached = modeCache.get(cameraIndex);
            if (cached != null) return cached;
            List<Mode> out = new ArrayList<>();
            try {
                CameraManager cm = (CameraManager) getSystemService(CAMERA_SERVICE);
                String[] ids = cm.getCameraIdList();
                CameraCharacteristics ch = cm.getCameraCharacteristics(ids[Math.min(Math.max(cameraIndex, 0), ids.length - 1)]);
                StreamConfigurationMap map = ch.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP);
                MediaCodecInfo.VideoCapabilities enc = avcEncoderCapabilities();
                // fixed frame rates the auto-exposure can hold (ranges like [30, 30])
                java.util.TreeSet<Integer> rates = new java.util.TreeSet<>();
                for (Range<Integer> r : ch.get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES))
                    if (r.getLower().equals(r.getUpper())) rates.add(r.getUpper());
                java.util.Set<String> seen = new java.util.HashSet<>();
                for (Size sz : map.getOutputSizes(MediaCodec.class)) {
                    int w = sz.getWidth(), h = sz.getHeight();
                    if (w < 640 || !seen.add(w + "x" + h)) continue;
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
                java.util.Collections.sort(out, new java.util.Comparator<Mode>() {
                    @Override
                    public int compare(Mode a, Mode b) {
                        return Integer.compare(b.width * b.height, a.width * a.height);
                    }
                });
            } catch (Exception e) {
                Log.e(TAG, "cannot read camera modes", e);
            }
            modeCache.put(cameraIndex, out);
            return out;
        }
    }

    private static MediaCodecInfo.VideoCapabilities avcEncoderCapabilities() {
        for (MediaCodecInfo info : new android.media.MediaCodecList(android.media.MediaCodecList.REGULAR_CODECS).getCodecInfos()) {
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
        if (ms.isEmpty()) return s;
        Mode pick = null;
        long want = (long) s.width * s.height;
        for (Mode m : ms) if (m.width == s.width && m.height == s.height) pick = m;
        for (int pass = 0; pass < 2 && pick == null; pass++)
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

    private static Size pickSize(CameraCharacteristics ch, int w, int h) {
        StreamConfigurationMap map = ch.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP);
        Size[] sizes = map.getOutputSizes(MediaCodec.class);
        Size best = null;
        for (Size s : sizes) {
            if (s.getWidth() == w && s.getHeight() == h) return s;
            if (s.getWidth() <= w && s.getHeight() <= h && s.getWidth() * 9 == s.getHeight() * 16
                    && (best == null || s.getWidth() > best.getWidth())) {
                best = s;
            }
        }
        return best != null ? best : sizes[0];
    }

    private static Range<Integer> pickFpsRange(CameraCharacteristics ch, int fps) {
        Range<Integer>[] ranges = ch.get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES);
        Range<Integer> best = ranges[0];
        for (Range<Integer> r : ranges) {
            if (r.getLower() == fps && r.getUpper() == fps) return r;
            if (r.getUpper() == fps && (best.getUpper() != fps || r.getLower() > best.getLower())) best = r;
        }
        return best;
    }

    // ---------------------------------------------------------------- video

    /** About 8 Mbit/s for 1080p at 30 fps, scaled by pixels per second (1-40 Mbit/s). */
    static int bitrateFor(int w, int h, int fps) {
        double bps = 8e6 * ((double) w * h * fps) / (1920.0 * 1080 * 30);
        return (int) Math.max(1e6, Math.min(40e6, bps));
    }

    private void runVideo(final Socket socket) throws Exception {
        if (!settings().cameraOn) return;
        CameraInfo info = cameraInfo();
        Settings s = settings();
        final OutputStream out = socket.getOutputStream();
        HandlerThread codecThread = new HandlerThread("codec");
        codecThread.start();
        final MediaCodec enc = MediaCodec.createEncoderByType("video/avc");
        streamStarted();
        videoSocket = socket;
        try {
            MediaFormat f = MediaFormat.createVideoFormat("video/avc", info.size.getWidth(), info.size.getHeight());
            f.setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface);
            f.setInteger(MediaFormat.KEY_BIT_RATE, bitrateFor(info.size.getWidth(), info.size.getHeight(), s.fps));
            f.setInteger(MediaFormat.KEY_FRAME_RATE, s.fps);
            f.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 2);
            f.setInteger(MediaFormat.KEY_PRIORITY, 0);
            f.setInteger(MediaFormat.KEY_PROFILE, MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline);
            f.setInteger(MediaFormat.KEY_LEVEL, (long) info.size.getWidth() * info.size.getHeight() > 1920 * 1088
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
                                synchronized (lock) {
                                    status.cameraStreaming = true;
                                }
                                changed();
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
            Surface input = enc.createInputSurface();
            enc.start();
            synchronized (camLock) {
                encoderSurface = input;
            }
            reconfigureCamera();
            Log.i(TAG, "video started: " + info.size);

            InputStream in = socket.getInputStream();
            int c;
            while ((c = in.read()) >= 0) {
                if (c == 'k') {
                    Bundle p = new Bundle();
                    p.putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0);
                    enc.setParameters(p);
                }
            }
        } finally {
            videoSocket = null;
            synchronized (camLock) {
                encoderSurface = null;
            }
            reconfigureCamera(); // waits until the camera stops writing into the encoder
            try {
                enc.stop();
            } catch (Exception ignored) {
            }
            enc.release();
            codecThread.quitSafely();
            synchronized (lock) {
                status.cameraStreaming = false;
            }
            changed();
            streamStopped();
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
        streamStarted();
        audioSocket = socket;
        try {
            rec.startRecording();
            synchronized (lock) {
                status.micStreaming = true;
            }
            changed();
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
            synchronized (lock) {
                status.micStreaming = false;
            }
            changed();
            streamStopped();
        }
    }

    // ---------------------------------------------------------------- battery

    private final BroadcastReceiver batteryReceiver = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            int level = intent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1);
            int scale = intent.getIntExtra(BatteryManager.EXTRA_SCALE, 100);
            boolean plugged = intent.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) != 0;
            boolean update;
            synchronized (lock) {
                int pct = level < 0 ? -1 : level * 100 / scale;
                update = pct != status.batteryPct || plugged != status.plugged;
                status.batteryPct = pct;
                status.plugged = plugged;
            }
            if (update) {
                applyChargeLimit();
                changed();
            }
        }
    };

    private void applyChargeLimit() {
        boolean want;
        synchronized (lock) {
            if (status.batteryPct < 0) return;
            Boolean current = status.chargingEnabled;
            if (!settings.chargeLimit) want = true;
            else if (status.batteryPct >= settings.chargeStop) want = false;
            else if (status.batteryPct <= settings.chargeStop - CHARGE_HYSTERESIS) want = true;
            else want = current == null || current;
            if (current != null && current == want) return;
            status.chargingEnabled = want;
        }
        setCharging(want);
    }

    private static Boolean readChargingEnabled() {
        try (BufferedReader r = new BufferedReader(new FileReader(CHARGE_CONTROL))) {
            return "1".equals(r.readLine().trim());
        } catch (Exception e) {
            return null;
        }
    }

    private void setCharging(final boolean on) {
        new Thread(new Runnable() {
            @Override
            public void run() {
                boolean ok = false;
                try {
                    Process p = Runtime.getRuntime().exec(new String[]{
                            "su", "-c", "echo " + (on ? 1 : 0) + " > " + CHARGE_CONTROL});
                    ok = p.waitFor() == 0;
                } catch (Exception e) {
                    Log.e(TAG, "charge control failed", e);
                }
                Log.i(TAG, "charging " + (on ? "enabled" : "paused") + (ok ? "" : " FAILED"));
                synchronized (lock) {
                    status.chargeControlFailed = !ok;
                    status.chargingEnabled = ok ? on : readChargingEnabled();
                }
                changed();
            }
        }, "charge-control").start();
    }
}
