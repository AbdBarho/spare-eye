package local.spareeye;

import android.app.Activity;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.ServiceConnection;
import android.graphics.Color;
import android.graphics.Matrix;
import android.graphics.RectF;
import android.graphics.SurfaceTexture;
import android.graphics.Typeface;
import android.os.Bundle;
import android.os.IBinder;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.TextureView;
import android.view.View;
import android.view.ViewGroup;
import android.widget.AdapterView;
import android.widget.ArrayAdapter;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.RadioButton;
import android.widget.RadioGroup;
import android.widget.ScrollView;
import android.widget.SeekBar;
import android.widget.Spinner;
import android.widget.Switch;
import android.widget.TextView;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

/** Status, live preview and settings. The PC follows whatever is set here. */
public class MainActivity extends Activity implements StreamService.Listener {

    private StreamService service;
    private SurfaceTexture texture;
    private boolean binding;      // controls are being set from the service's state: not user input
    private int boundSize = -1;   // resolution list position last set from state (the list reports it later)

    private FrameLayout previewBox;
    private TextureView preview;
    private TextView previewNote, chargeWarning;
    private TextView pcValue, cameraValue, micValue, batteryValue;
    private Switch cameraSwitch, mirrorSwitch, aeSwitch, awbSwitch, micSwitch, limitSwitch;
    private RadioGroup lensGroup, rotationGroup, fpsGroup, focusGroup, micModeGroup, limitGroup;
    private Spinner sizeSpinner;
    private SeekBar zoomBar, distanceBar;
    private TextView zoomValue, distanceValue;
    private List<StreamService.Mode> modes = new ArrayList<>();
    private final List<View> cameraControls = new ArrayList<>();
    private final List<View> zoomControls = new ArrayList<>();
    private final List<View> focusControls = new ArrayList<>();
    private final List<View> refocusControls = new ArrayList<>();
    private final List<View> distanceControls = new ArrayList<>();
    private final List<View> aeControls = new ArrayList<>();
    private final List<View> awbControls = new ArrayList<>();
    private final List<View> micControls = new ArrayList<>();
    private final List<View> limitControls = new ArrayList<>();

    private static final int[] ROTATIONS = {0, 90, 180, 270};
    private static final String[] FOCUS_MODES = {"auto", "lock", "manual"};
    private static final String[] MIC_MODES = {"standard", "raw", "camcorder"};
    private static final int[] LIMITS = {60, 70, 80};

    private interface Change {
        void apply(Settings s);
    }

    private interface Toggle {
        void set(Settings s, boolean on);
    }

    private interface Pick {
        void set(Settings s, int index);
    }

    // ---------------------------------------------------------------- lifecycle

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        startService(new Intent(this, StreamService.class));
        setContentView(buildUi());
    }

    @Override
    protected void onStart() {
        super.onStart();
        bindService(new Intent(this, StreamService.class), connection, Context.BIND_AUTO_CREATE);
    }

    @Override
    protected void onResume() {
        super.onResume();
        if (service != null) service.applyChargeLimit(); // back from Magisk, say; on first open the connection does it
    }

    @Override
    protected void onStop() {
        super.onStop();
        if (service != null) {
            service.removeListener(this);
            service.detachPreview(() -> {
            });
            unbindService(connection);
            service = null;
        }
    }

    private final ServiceConnection connection = new ServiceConnection() {
        @Override
        public void onServiceConnected(ComponentName name, IBinder b) {
            service = ((StreamService.LocalBinder) b).service();
            service.addListener(MainActivity.this);
            if (texture != null) service.attachPreview(texture);
            service.applyChargeLimit(); // picks up a fix made outside the app, such as granting root in Magisk
            onChanged();
        }

        @Override
        public void onServiceDisconnected(ComponentName name) {
            service = null;
        }
    };

    @Override
    public void onChanged() {
        if (service == null) return;
        Settings s = service.settings();
        StreamService.Status st = service.status();
        binding = true;

        pcValue.setText(StreamService.pcText(st));
        cameraValue.setText(StreamService.cameraText(st, s));
        micValue.setText(StreamService.micText(st, s));
        batteryValue.setText(StreamService.batteryText(st, s));

        cameraSwitch.setChecked(s.cameraOn);
        checkIndex(lensGroup, s.camera);
        checkIndex(rotationGroup, indexOf(ROTATIONS, s.rotation));
        mirrorSwitch.setChecked(s.mirror);
        bindModes(s);
        setEnabled(cameraControls, s.cameraOn);

        StreamService.CameraFacts f = service.facts(s.camera);
        checkIndex(focusGroup, Math.max(0, Arrays.asList(FOCUS_MODES).indexOf(s.focus)));
        if (StreamService.zoomFor(f.maxZoom, zoomBar.getProgress()) != s.zoom) // several positions share a zoom
            zoomBar.setProgress(StreamService.zoomPos(f.maxZoom, s.zoom));
        zoomValue.setText(StreamService.zoomText(s.zoom));
        distanceBar.setProgress(s.focusPos);
        distanceValue.setText(StreamService.distanceText(f, s.focusPos));
        setEnabled(zoomControls, s.cameraOn && f.maxZoom > 10);
        aeSwitch.setChecked(s.aeLock);
        awbSwitch.setChecked(s.awbLock);
        setEnabled(focusControls, s.cameraOn && f.autoFocus);
        setEnabled(refocusControls, s.cameraOn && f.autoFocus && s.focus.equals("lock"));
        setEnabled(distanceControls, s.cameraOn && f.manualFocus && s.focus.equals("manual"));
        setEnabled(aeControls, s.cameraOn && f.aeLock);
        setEnabled(awbControls, s.cameraOn && f.awbLock);

        micSwitch.setChecked(s.micOn);
        checkIndex(micModeGroup, Math.max(0, Arrays.asList(MIC_MODES).indexOf(s.micMode)));
        setEnabled(micControls, s.micOn);

        limitSwitch.setChecked(s.chargeLimit);
        checkIndex(limitGroup, indexOf(LIMITS, s.chargeStop));
        setEnabled(limitControls, s.chargeLimit);
        chargeWarning.setVisibility(st.chargeError != null ? View.VISIBLE : View.GONE);
        chargeWarning.setText(st.chargeError);

        previewNote.setVisibility(!s.cameraOn || st.cameraError != null ? View.VISIBLE : View.GONE);
        previewNote.setText(StreamService.cameraText(st, s));
        binding = false;
        layoutPreview();
    }

    private void change(Change c) {
        if (binding || service == null) return;
        Settings s = service.settings();
        c.apply(s);
        service.updateSettings(s);
    }

    // ---------------------------------------------------------------- preview

    /** Sizes the preview box to the webcam's shape and draws the image as the PC will show it. */
    private void layoutPreview() {
        if (service == null) return;
        int vw = previewBox.getWidth();
        if (vw == 0) return;
        Settings s = service.settings();
        StreamService.CameraFacts facts = service.facts(s.camera);
        int w = s.width, h = s.height;
        boolean portrait = s.rotation % 180 != 0;
        float outW = portrait ? h : w, outH = portrait ? w : h;
        // at most 40% of the screen, so the settings below stay in reach
        int vh = (int) Math.min(vw * Math.min(outH / outW, 1f), getResources().getDisplayMetrics().heightPixels * 0.4f);
        ViewGroup.LayoutParams lp = previewBox.getLayoutParams();
        if (lp.height != vh) {
            lp.height = vh;
            previewBox.setLayoutParams(lp);
        }

        // The camera delivers the preview upright for the phone held in portrait (and mirrored for
        // the front camera). Undo that, then apply the same rotation/mirror the PC applies to the
        // raw sensor image.
        float cx = vw / 2f, cy = vh / 2f;
        boolean sideways = facts.sensorOrientation % 180 != 0;
        float pw = sideways ? h : w, ph = sideways ? w : h; // displayed content size before rotation
        Matrix m = new Matrix();
        m.setRectToRect(new RectF(0, 0, vw, vh), new RectF(cx - pw / 2, cy - ph / 2, cx + pw / 2, cy + ph / 2),
                Matrix.ScaleToFit.FILL);
        if (facts.front) m.postScale(-1, 1, cx, cy);
        int angle = ((s.rotation - facts.sensorOrientation) % 360 + 360) % 360;
        m.postRotate(angle, cx, cy);
        float rw = angle % 180 == 0 ? pw : ph, rh = angle % 180 == 0 ? ph : pw;
        float scale = Math.min(vw / rw, vh / rh);
        m.postScale(scale, scale, cx, cy);
        if (s.mirror) m.postScale(-1, 1, cx, cy);
        preview.setTransform(m);
    }

    // ---------------------------------------------------------------- UI construction

    /** The preview stays at the top while the settings below it scroll, so every change can be watched. */
    private View buildUi() {
        LinearLayout screen = new LinearLayout(this);
        screen.setOrientation(LinearLayout.VERTICAL);
        screen.setPadding(dp(16), dp(16), dp(16), 0);
        ScrollView scroll = new ScrollView(this);
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(0, 0, 0, dp(24));
        // keep the screen at the top on open instead of scrolling to the first switch
        root.setFocusableInTouchMode(true);
        root.setDescendantFocusability(ViewGroup.FOCUS_BEFORE_DESCENDANTS);
        scroll.addView(root);

        previewBox = new FrameLayout(this);
        previewBox.setBackgroundColor(Color.BLACK);
        preview = new TextureView(this);
        preview.setSurfaceTextureListener(new TextureView.SurfaceTextureListener() {
            @Override
            public void onSurfaceTextureAvailable(SurfaceTexture st, int w, int h) {
                texture = st;
                if (service != null) service.attachPreview(st);
                layoutPreview();
            }

            @Override
            public void onSurfaceTextureSizeChanged(SurfaceTexture st, int w, int h) {
                layoutPreview();
            }

            @Override
            public boolean onSurfaceTextureDestroyed(SurfaceTexture st) {
                texture = null;
                if (service != null) service.detachPreview(st::release);
                else st.release(); // already detached in onStop
                return false;
            }

            @Override
            public void onSurfaceTextureUpdated(SurfaceTexture st) {
            }
        });
        previewBox.addView(preview, new FrameLayout.LayoutParams(-1, -1));
        previewNote = new TextView(this);
        previewNote.setTextColor(Color.WHITE);
        previewNote.setGravity(Gravity.CENTER);
        previewBox.addView(previewNote, new FrameLayout.LayoutParams(-1, -1));
        previewBox.addOnLayoutChangeListener((v, l, t, r, b, ol, ot, or, ob) -> {
            if (r - l != or - ol) layoutPreview();
        });
        screen.addView(previewBox, new LinearLayout.LayoutParams(-1, dp(200)));
        screen.addView(scroll, new LinearLayout.LayoutParams(-1, 0, 1));

        header(root, "Status");
        pcValue = statusRow(root, "PC");
        cameraValue = statusRow(root, "Camera");
        micValue = statusRow(root, "Microphone");
        batteryValue = statusRow(root, "Battery");

        header(root, "Camera");
        cameraSwitch = switchRow(root, "Camera", null, (s, on) -> s.cameraOn = on);
        lensGroup = choiceRow(root, "Lens", new String[]{"Back", "Front"}, cameraControls, (s, i) -> s.camera = i);
        rotationGroup = choiceRow(root, "Rotation", new String[]{"0°", "90°", "180°", "270°"}, cameraControls,
                (s, i) -> s.rotation = ROTATIONS[i]);
        mirrorSwitch = switchRow(root, "Mirror", cameraControls, (s, on) -> s.mirror = on);
        sizeSpinner = spinnerRow(root, "Resolution", cameraControls);
        fpsGroup = choiceRow(root, "Frame rate", new String[0], cameraControls, (s, i) -> {
            StreamService.Mode m = StreamService.Mode.find(modes, s.width, s.height);
            if (m != null && i < m.fps.length) s.fps = m.fps[i];
        });
        note(root, "Apps on the PC reopen the camera when its shape changes (rotation between landscape and portrait, or resolution).");

        header(root, "Zoom, focus and exposure");
        zoomValue = new TextView(this);
        zoomBar = sliderRow(root, "Zoom", zoomValue, zoomControls, (s, p) -> s.zoom = StreamService.zoomFor(
                service.facts(s.camera).maxZoom, p));
        focusGroup = choiceRow(root, "Focus", new String[]{"Auto", "Locked", "Manual"}, focusControls,
                (s, i) -> s.focus = FOCUS_MODES[i]);
        Button refocus = new Button(this);
        refocus.setText("Refocus");
        refocus.setOnClickListener(v -> {
            if (service != null) service.refocus();
        });
        root.addView(refocus, new LinearLayout.LayoutParams(-2, -2));
        refocusControls.add(refocus);
        distanceValue = new TextView(this);
        distanceBar = sliderRow(root, "Focus distance", distanceValue, distanceControls, (s, p) -> s.focusPos = p);
        aeSwitch = switchRow(root, "Exposure lock", aeControls, (s, on) -> s.aeLock = on);
        awbSwitch = switchRow(root, "White balance lock", awbControls, (s, on) -> s.awbLock = on);
        note(root, "Locked focus, exposure and white balance are set when the camera starts, then held.");

        header(root, "Microphone");
        micSwitch = switchRow(root, "Microphone", null, (s, on) -> s.micOn = on);
        micModeGroup = choiceRow(root, "Mode", new String[]{"Standard", "Raw", "Camcorder"}, micControls,
                (s, i) -> s.micMode = MIC_MODES[i]);

        header(root, "Battery");
        chargeWarning = text("", 15);
        chargeWarning.setTextColor(getColor(android.R.color.holo_red_dark));
        chargeWarning.setPadding(0, dp(4), 0, dp(4));
        root.addView(chargeWarning);
        limitSwitch = switchRow(root, "Charge limit", null, (s, on) -> s.chargeLimit = on);
        limitGroup = choiceRow(root, "Stop at", new String[]{"60%", "70%", "80%"}, limitControls,
                (s, i) -> s.chargeStop = LIMITS[i]);
        note(root, "Charging resumes 10% below the limit.");
        return screen;
    }

    /** Fills resolution and frame-rate choices from what the selected camera supports. */
    private void bindModes(Settings s) {
        List<StreamService.Mode> next = service.modes(s.camera);
        if (next != modes) { // the service keeps one list per camera
            modes = next;
            List<String> labels = new ArrayList<>();
            for (StreamService.Mode m : modes) labels.add(sizeLabel(m.width, m.height));
            ArrayAdapter<String> a = new ArrayAdapter<>(this, android.R.layout.simple_spinner_item, labels);
            a.setDropDownViewResource(android.R.layout.simple_spinner_dropdown_item);
            sizeSpinner.setAdapter(a);
        }
        StreamService.Mode m = StreamService.Mode.find(modes, s.width, s.height);
        boundSize = modes.indexOf(m);
        if (m != null) sizeSpinner.setSelection(boundSize);

        int[] rates = m == null ? new int[0] : m.fps;
        String[] labels = new String[rates.length];
        for (int i = 0; i < rates.length; i++) labels[i] = rates[i] + " fps";
        setOptions(fpsGroup, labels, cameraControls);
        checkIndex(fpsGroup, indexOf(rates, s.fps));
    }

    private static String sizeLabel(int w, int h) {
        String shape = w * 9 == h * 16 ? "16:9" : w * 3 == h * 4 ? "4:3" : w * 2 == h * 3 ? "3:2" : "";
        String name = !shape.equals("16:9") ? "" : h == 2160 ? "4K" : h == 1080 ? "1080p" : h == 720 ? "720p" : "";
        String extra = name.isEmpty() ? shape : shape.isEmpty() ? name : name + ", " + shape;
        return w + " × " + h + (extra.isEmpty() ? "" : "  (" + extra + ")");
    }

    // ---------------------------------------------------------------- rows

    private TextView text(String s, int sp) {
        TextView t = new TextView(this);
        t.setText(s);
        t.setTextSize(TypedValue.COMPLEX_UNIT_SP, sp);
        return t;
    }

    private void header(LinearLayout root, String label) {
        TextView t = text(label, 14);
        t.setTypeface(Typeface.DEFAULT_BOLD);
        t.setTextColor(accentColor());
        t.setPadding(0, dp(24), 0, dp(4));
        root.addView(t);
    }

    private void note(LinearLayout root, String label) {
        TextView t = text(label, 13);
        t.setPadding(0, dp(4), 0, 0);
        root.addView(t);
    }

    private TextView statusRow(LinearLayout root, String label) {
        LinearLayout row = new LinearLayout(this);
        row.setPadding(0, dp(6), 0, dp(6));
        row.addView(text(label, 16), new LinearLayout.LayoutParams(dp(112), -2));
        TextView v = text("", 16);
        v.setTextColor(primaryTextColor());
        row.addView(v, new LinearLayout.LayoutParams(0, -2, 1));
        root.addView(row);
        return v;
    }

    /** A switch; `group` (if any) is the set of controls it is enabled with. */
    private Switch switchRow(LinearLayout root, String label, List<View> group, Toggle setter) {
        Switch s = new Switch(this);
        s.setText(label);
        s.setTextSize(TypedValue.COMPLEX_UNIT_SP, 16);
        s.setPadding(0, dp(10), 0, dp(10));
        s.setOnCheckedChangeListener((b, on) -> change(st -> setter.set(st, on)));
        root.addView(s, new LinearLayout.LayoutParams(-1, -2));
        if (group != null) group.add(s);
        return s;
    }

    /** A label above a control, both enabled with `group`. */
    private void labeledRow(LinearLayout root, String label, View control, List<View> group) {
        LinearLayout row = new LinearLayout(this);
        row.setOrientation(LinearLayout.VERTICAL);
        row.setPadding(0, dp(8), 0, dp(4));
        TextView l = text(label, 16);
        row.addView(l);
        row.addView(control, new LinearLayout.LayoutParams(-1, -2));
        root.addView(row);
        group.add(l);
        group.add(control);
    }

    private RadioGroup choiceRow(LinearLayout root, String label, String[] options, List<View> group, Pick setter) {
        RadioGroup rg = new RadioGroup(this);
        rg.setOrientation(RadioGroup.HORIZONTAL);
        rg.setOnCheckedChangeListener((g, id) -> {
            int i = g.indexOfChild(g.findViewById(id));
            if (i >= 0) change(s -> setter.set(s, i));
        });
        labeledRow(root, label, rg, group);
        setOptions(rg, options, group);
        return rg;
    }

    private Spinner spinnerRow(LinearLayout root, String label, List<View> group) {
        Spinner sp = new Spinner(this);
        sp.setOnItemSelectedListener(new AdapterView.OnItemSelectedListener() {
            @Override
            public void onItemSelected(AdapterView<?> parent, View view, int position, long id) {
                if (position == boundSize || position >= modes.size()) return; // not a user's pick
                StreamService.Mode m = modes.get(position);
                change(s -> {
                    s.width = m.width;
                    s.height = m.height;
                });
            }

            @Override
            public void onNothingSelected(AdapterView<?> parent) {
            }
        });
        labeledRow(root, label, sp, group);
        return sp;
    }

    /** A label above a 0-100 slider, with `value` (the setting as text, kept current by onChanged) on its right. */
    private SeekBar sliderRow(LinearLayout root, String label, TextView value, List<View> group, Pick setter) {
        LinearLayout bar = new LinearLayout(this);
        bar.setGravity(Gravity.CENTER_VERTICAL);
        SeekBar sb = new SeekBar(this);
        sb.setMax(100);
        sb.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
            @Override
            public void onProgressChanged(SeekBar b, int p, boolean fromUser) {
                if (fromUser) change(s -> setter.set(s, p));
            }

            @Override
            public void onStartTrackingTouch(SeekBar b) {
            }

            @Override
            public void onStopTrackingTouch(SeekBar b) {
            }
        });
        value.setTextSize(TypedValue.COMPLEX_UNIT_SP, 15);
        value.setGravity(Gravity.END);
        bar.addView(sb, new LinearLayout.LayoutParams(0, -2, 1));
        bar.addView(value, new LinearLayout.LayoutParams(dp(64), -2));
        labeledRow(root, label, bar, group);
        group.add(sb);
        group.add(value);
        return sb;
    }

    /** Replaces a radio group's options, keeping the enable/disable group in sync. */
    private void setOptions(RadioGroup rg, String[] options, List<View> group) {
        boolean same = rg.getChildCount() == options.length;
        for (int i = 0; same && i < options.length; i++)
            same = ((RadioButton) rg.getChildAt(i)).getText().toString().equals(options[i]);
        if (same) return;
        for (int i = 0; i < rg.getChildCount(); i++) group.remove(rg.getChildAt(i));
        rg.removeAllViews();
        for (String o : options) {
            RadioButton b = new RadioButton(this);
            b.setId(View.generateViewId());
            b.setText(o);
            b.setTextSize(TypedValue.COMPLEX_UNIT_SP, 15);
            rg.addView(b, new RadioGroup.LayoutParams(0, -2, 1));
            group.add(b);
        }
    }

    // ---------------------------------------------------------------- helpers

    private static void checkIndex(RadioGroup g, int i) {
        if (i >= 0 && i < g.getChildCount()) g.check(g.getChildAt(i).getId());
    }

    /** Enables or dims views; a view inside another listed view is dimmed by that one only. */
    private static void setEnabled(List<View> views, boolean on) {
        for (View v : views) {
            v.setEnabled(on);
            v.setAlpha(on || views.contains(v.getParent()) ? 1f : 0.4f);
        }
    }

    private static int indexOf(int[] values, int v) {
        for (int i = 0; i < values.length; i++) if (values[i] == v) return i;
        return -1;
    }

    private int accentColor() {
        TypedValue tv = new TypedValue();
        getTheme().resolveAttribute(android.R.attr.colorAccent, tv, true);
        return tv.data;
    }

    private int primaryTextColor() {
        TypedValue tv = new TypedValue();
        getTheme().resolveAttribute(android.R.attr.textColorPrimary, tv, true);
        return getResources().getColorStateList(tv.resourceId, getTheme()).getDefaultColor();
    }

    private int dp(int v) {
        return (int) (v * getResources().getDisplayMetrics().density + 0.5f);
    }
}
