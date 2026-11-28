package local.phonecam;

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
import android.widget.CompoundButton;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.RadioButton;
import android.widget.RadioGroup;
import android.widget.AdapterView;
import android.widget.ArrayAdapter;
import android.widget.ScrollView;
import android.widget.Spinner;
import android.widget.Switch;
import android.widget.TextView;

import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/** Status, live preview and settings. The PC follows whatever is set here. */
public class MainActivity extends Activity implements StreamService.Listener {

    private StreamService service;
    private final ExecutorService previewOps = Executors.newSingleThreadExecutor();
    private SurfaceTexture texture;
    private boolean binding; // true while controls are being set from state (suppresses callbacks)

    private FrameLayout previewBox;
    private TextureView preview;
    private TextView previewNote;
    private TextView pcValue, cameraValue, micValue, batteryValue;
    private Switch cameraSwitch, mirrorSwitch, micSwitch, limitSwitch;
    private RadioGroup lensGroup, rotationGroup, fpsGroup, micModeGroup, limitGroup;
    private Spinner sizeSpinner;
    private List<StreamService.Mode> modes = new ArrayList<>();
    private String modesKey = "";
    private final List<View> cameraControls = new ArrayList<>();
    private final List<View> micControls = new ArrayList<>();
    private final List<View> limitControls = new ArrayList<>();

    private static final int[] ROTATIONS = {0, 90, 180, 270};
    private static final String[] MIC_MODES = {"standard", "raw", "camcorder"};
    private static final int[] LIMITS = {60, 70, 80};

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
    protected void onStop() {
        super.onStop();
        if (service != null) {
            service.removeListener(this);
            final StreamService s = service;
            previewOps.execute(new Runnable() {
                @Override
                public void run() {
                    s.setPreviewTexture(null);
                }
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
            attachPreview();
            onChanged();
        }

        @Override
        public void onServiceDisconnected(ComponentName name) {
            service = null;
        }
    };

    private void attachPreview() {
        final StreamService s = service;
        final SurfaceTexture t = texture;
        if (s == null || t == null) return;
        previewOps.execute(new Runnable() {
            @Override
            public void run() {
                s.setPreviewTexture(t);
            }
        });
    }

    @Override
    public void onChanged() {
        if (service == null) return;
        Settings s = service.settings();
        StreamService.Status st = service.status();
        binding = true;

        pcValue.setText(st.pcConnections > 0 ? "Connected" : "Not connected");
        String camName = s.camera == 0 ? "Back" : "Front";
        cameraValue.setText(!s.cameraOn ? "Off"
                : st.cameraError != null ? st.cameraError
                : st.cameraStreaming ? "In use by the PC (" + camName + ")"
                : "Ready, not in use");
        micValue.setText(!s.micOn ? "Off" : st.micStreaming ? "Streaming to the PC" : "Ready, PC not connected");
        batteryValue.setText(StreamService.batteryText(st, s).replace("Battery ", ""));

        cameraSwitch.setChecked(s.cameraOn);
        lensGroup.check(lensGroup.getChildAt(s.camera).getId());
        rotationGroup.check(rotationGroup.getChildAt(indexOf(ROTATIONS, s.rotation)).getId());
        mirrorSwitch.setChecked(s.mirror);
        bindModes(s);
        setEnabled(cameraControls, s.cameraOn);

        micSwitch.setChecked(s.micOn);
        micModeGroup.check(micModeGroup.getChildAt(indexOf(MIC_MODES, s.micMode)).getId());
        setEnabled(micControls, s.micOn);

        limitSwitch.setChecked(s.chargeLimit);
        limitGroup.check(limitGroup.getChildAt(indexOf(LIMITS, s.chargeStop)).getId());
        setEnabled(limitControls, s.chargeLimit);

        previewNote.setVisibility(!s.cameraOn || st.cameraError != null ? View.VISIBLE : View.GONE);
        previewNote.setText(!s.cameraOn ? "Camera off" : st.cameraError);
        binding = false;
        layoutPreview();
    }

    private interface Change {
        void apply(Settings s);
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
        StreamService.CameraInfo info = service.cameraInfo();
        int w = info.size.getWidth(), h = info.size.getHeight();
        boolean portrait = s.rotation % 180 != 0;
        float outW = portrait ? h : w, outH = portrait ? w : h;
        int vh = (int) (vw * Math.min(outH / outW, 1f));
        ViewGroup.LayoutParams lp = previewBox.getLayoutParams();
        if (lp.height != vh) {
            lp.height = vh;
            previewBox.setLayoutParams(lp);
        }

        // The camera delivers the preview upright for the phone held in portrait (and mirrored for
        // the front camera). Undo that, then apply the same rotation/mirror the PC applies to the
        // raw sensor image.
        float cx = vw / 2f, cy = vh / 2f;
        boolean sideways = info.sensorOrientation % 180 != 0;
        float pw = sideways ? h : w, ph = sideways ? w : h; // displayed content size before rotation
        Matrix m = new Matrix();
        m.setRectToRect(new RectF(0, 0, vw, vh), new RectF(cx - pw / 2, cy - ph / 2, cx + pw / 2, cy + ph / 2),
                Matrix.ScaleToFit.FILL);
        if (info.front) m.postScale(-1, 1, cx, cy);
        int angle = ((s.rotation - info.sensorOrientation) % 360 + 360) % 360;
        m.postRotate(angle, cx, cy);
        float rw = angle % 180 == 0 ? pw : ph, rh = angle % 180 == 0 ? ph : pw;
        float scale = Math.min(vw / rw, vh / rh);
        m.postScale(scale, scale, cx, cy);
        if (s.mirror) m.postScale(-1, 1, cx, cy);
        preview.setTransform(m);
    }

    // ---------------------------------------------------------------- UI construction

    private View buildUi() {
        ScrollView scroll = new ScrollView(this);
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(dp(16), dp(16), dp(16), dp(24));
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
                attachPreview();
                layoutPreview();
            }

            @Override
            public void onSurfaceTextureSizeChanged(SurfaceTexture st, int w, int h) {
                layoutPreview();
            }

            @Override
            public boolean onSurfaceTextureDestroyed(final SurfaceTexture st) {
                texture = null;
                final StreamService s = service;
                previewOps.execute(new Runnable() {
                    @Override
                    public void run() {
                        if (s != null) s.setPreviewTexture(null);
                        st.release();
                    }
                });
                return false; // released above, once the camera has stopped using it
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
        previewBox.addOnLayoutChangeListener(new View.OnLayoutChangeListener() {
            @Override
            public void onLayoutChange(View v, int l, int t, int r, int b, int ol, int ot, int or, int ob) {
                if (r - l != or - ol) layoutPreview();
            }
        });
        root.addView(previewBox, new LinearLayout.LayoutParams(-1, dp(200)));

        header(root, "Status");
        pcValue = statusRow(root, "PC");
        cameraValue = statusRow(root, "Camera");
        micValue = statusRow(root, "Microphone");
        batteryValue = statusRow(root, "Battery");

        header(root, "Camera");
        cameraSwitch = switchRow(root, "Camera", new CompoundButton.OnCheckedChangeListener() {
            @Override
            public void onCheckedChanged(CompoundButton b, final boolean on) {
                change(new Change() {
                    public void apply(Settings s) { s.cameraOn = on; }
                });
            }
        });
        lensGroup = choiceRow(root, "Lens", new String[]{"Back", "Front"}, cameraControls, new Choice() {
            public void chosen(final int i) {
                change(new Change() {
                    public void apply(Settings s) { s.camera = i; }
                });
            }
        });
        rotationGroup = choiceRow(root, "Rotation", new String[]{"0°", "90°", "180°", "270°"}, cameraControls, new Choice() {
            public void chosen(final int i) {
                change(new Change() {
                    public void apply(Settings s) { s.rotation = ROTATIONS[i]; }
                });
            }
        });
        mirrorSwitch = switchRow(root, "Mirror", new CompoundButton.OnCheckedChangeListener() {
            @Override
            public void onCheckedChanged(CompoundButton b, final boolean on) {
                change(new Change() {
                    public void apply(Settings s) { s.mirror = on; }
                });
            }
        });
        cameraControls.add(mirrorSwitch);
        sizeSpinner = spinnerRow(root, "Resolution", cameraControls, new Choice() {
            public void chosen(final int i) {
                if (i >= modes.size()) return;
                final StreamService.Mode m = modes.get(i);
                change(new Change() {
                    public void apply(Settings s) {
                        s.width = m.width;
                        s.height = m.height;
                    }
                });
            }
        });
        fpsGroup = choiceRow(root, "Frame rate", new String[0], cameraControls, new Choice() {
            public void chosen(final int i) {
                final StreamService.Mode m = currentMode();
                if (m == null || i >= m.fps.length) return;
                change(new Change() {
                    public void apply(Settings s) { s.fps = m.fps[i]; }
                });
            }
        });
        note(root, "Apps on the PC reopen the camera when its shape changes (rotation between landscape and portrait, or resolution).");

        header(root, "Microphone");
        micSwitch = switchRow(root, "Microphone", new CompoundButton.OnCheckedChangeListener() {
            @Override
            public void onCheckedChanged(CompoundButton b, final boolean on) {
                change(new Change() {
                    public void apply(Settings s) { s.micOn = on; }
                });
            }
        });
        micModeGroup = choiceRow(root, "Mode", new String[]{"Standard", "Raw", "Camcorder"}, micControls, new Choice() {
            public void chosen(final int i) {
                change(new Change() {
                    public void apply(Settings s) { s.micMode = MIC_MODES[i]; }
                });
            }
        });

        header(root, "Battery");
        limitSwitch = switchRow(root, "Charge limit", new CompoundButton.OnCheckedChangeListener() {
            @Override
            public void onCheckedChanged(CompoundButton b, final boolean on) {
                change(new Change() {
                    public void apply(Settings s) { s.chargeLimit = on; }
                });
            }
        });
        limitGroup = choiceRow(root, "Stop at", new String[]{"60%", "70%", "80%"}, limitControls, new Choice() {
            public void chosen(final int i) {
                change(new Change() {
                    public void apply(Settings s) { s.chargeStop = LIMITS[i]; }
                });
            }
        });
        note(root, "Charging resumes 10% below the limit.");
        return scroll;
    }

    private interface Choice {
        void chosen(int index);
    }

    /** Fills resolution and frame-rate choices from what the selected camera supports. */
    private void bindModes(Settings s) {
        modes = service.modes(s.camera);
        StringBuilder key = new StringBuilder();
        for (StreamService.Mode m : modes) key.append(m.width).append('x').append(m.height).append(';');
        if (!key.toString().equals(modesKey)) {
            modesKey = key.toString();
            List<String> labels = new ArrayList<>();
            for (StreamService.Mode m : modes) labels.add(sizeLabel(m.width, m.height));
            ArrayAdapter<String> a = new ArrayAdapter<>(this, android.R.layout.simple_spinner_item, labels);
            a.setDropDownViewResource(android.R.layout.simple_spinner_dropdown_item);
            sizeSpinner.setAdapter(a);
        }
        for (int i = 0; i < modes.size(); i++)
            if (modes.get(i).width == s.width && modes.get(i).height == s.height) sizeSpinner.setSelection(i);

        StreamService.Mode m = currentMode();
        int[] rates = m == null ? new int[0] : m.fps;
        String[] labels = new String[rates.length];
        for (int i = 0; i < rates.length; i++) labels[i] = rates[i] + " fps";
        setOptions(fpsGroup, labels, cameraControls);
        for (int i = 0; i < rates.length; i++) if (rates[i] == s.fps) fpsGroup.check(fpsGroup.getChildAt(i).getId());
    }

    private StreamService.Mode currentMode() {
        if (service == null) return null;
        Settings s = service.settings();
        for (StreamService.Mode m : modes) if (m.width == s.width && m.height == s.height) return m;
        return null;
    }

    private static String sizeLabel(int w, int h) {
        String shape = w * 9 == h * 16 ? "16:9" : w * 3 == h * 4 ? "4:3" : w * 2 == h * 3 ? "3:2" : "";
        String name = !shape.equals("16:9") ? "" : h == 2160 ? "4K" : h == 1080 ? "1080p" : h == 720 ? "720p" : "";
        String extra = name.isEmpty() ? shape : shape.isEmpty() ? name : name + ", " + shape;
        return w + " × " + h + (extra.isEmpty() ? "" : "  (" + extra + ")");
    }

    private Spinner spinnerRow(LinearLayout root, String label, List<View> group, final Choice c) {
        LinearLayout row = new LinearLayout(this);
        row.setOrientation(LinearLayout.VERTICAL);
        row.setPadding(0, dp(8), 0, dp(4));
        TextView l = new TextView(this);
        l.setText(label);
        l.setTextSize(TypedValue.COMPLEX_UNIT_SP, 16);
        row.addView(l);
        Spinner sp = new Spinner(this);
        sp.setOnItemSelectedListener(new AdapterView.OnItemSelectedListener() {
            @Override
            public void onItemSelected(AdapterView<?> parent, View view, int position, long id) {
                // also fires after setSelection(); change() is a no-op when nothing differs
                StreamService.Mode cur = currentMode();
                if (position < modes.size() && modes.get(position) != cur) c.chosen(position);
            }

            @Override
            public void onNothingSelected(AdapterView<?> parent) {
            }
        });
        row.addView(sp, new LinearLayout.LayoutParams(-1, -2));
        root.addView(row);
        group.add(l);
        group.add(sp);
        return sp;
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

    private void header(LinearLayout root, String text) {
        TextView t = new TextView(this);
        t.setText(text);
        t.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14);
        t.setTypeface(Typeface.DEFAULT_BOLD);
        t.setTextColor(accentColor());
        t.setPadding(0, dp(24), 0, dp(4));
        root.addView(t);
    }

    private TextView statusRow(LinearLayout root, String label) {
        LinearLayout row = new LinearLayout(this);
        row.setPadding(0, dp(6), 0, dp(6));
        TextView l = new TextView(this);
        l.setText(label);
        l.setTextSize(TypedValue.COMPLEX_UNIT_SP, 16);
        row.addView(l, new LinearLayout.LayoutParams(dp(112), -2));
        TextView v = new TextView(this);
        v.setTextSize(TypedValue.COMPLEX_UNIT_SP, 16);
        v.setTextColor(primaryTextColor());
        row.addView(v, new LinearLayout.LayoutParams(0, -2, 1));
        root.addView(row);
        return v;
    }

    private Switch switchRow(LinearLayout root, String label, CompoundButton.OnCheckedChangeListener l) {
        Switch s = new Switch(this);
        s.setText(label);
        s.setTextSize(TypedValue.COMPLEX_UNIT_SP, 16);
        s.setPadding(0, dp(10), 0, dp(10));
        s.setOnCheckedChangeListener(l);
        root.addView(s, new LinearLayout.LayoutParams(-1, -2));
        return s;
    }

    private RadioGroup choiceRow(LinearLayout root, String label, String[] options, List<View> group, final Choice c) {
        LinearLayout row = new LinearLayout(this);
        row.setOrientation(LinearLayout.VERTICAL);
        row.setPadding(0, dp(8), 0, dp(4));
        TextView l = new TextView(this);
        l.setText(label);
        l.setTextSize(TypedValue.COMPLEX_UNIT_SP, 16);
        row.addView(l);
        final RadioGroup rg = new RadioGroup(this);
        rg.setOrientation(RadioGroup.HORIZONTAL);
        for (String o : options) {
            RadioButton b = new RadioButton(this);
            b.setId(View.generateViewId());
            b.setText(o);
            b.setTextSize(TypedValue.COMPLEX_UNIT_SP, 15);
            rg.addView(b, new RadioGroup.LayoutParams(0, -2, 1));
            if (group != null) group.add(b);
        }
        rg.setOnCheckedChangeListener(new RadioGroup.OnCheckedChangeListener() {
            @Override
            public void onCheckedChanged(RadioGroup g, int id) {
                int i = g.indexOfChild(g.findViewById(id));
                if (i >= 0) c.chosen(i);
            }
        });
        row.addView(rg, new LinearLayout.LayoutParams(-1, -2));
        root.addView(row);
        if (group != null) group.add(l);
        return rg;
    }

    private void note(LinearLayout root, String text) {
        TextView t = new TextView(this);
        t.setText(text);
        t.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13);
        t.setPadding(0, dp(4), 0, 0);
        root.addView(t);
    }

    private static void setEnabled(List<View> views, boolean on) {
        for (View v : views) {
            v.setEnabled(on);
            v.setAlpha(on ? 1f : 0.4f);
        }
    }

    private static int indexOf(int[] values, int v) {
        for (int i = 0; i < values.length; i++) if (values[i] == v) return i;
        return 0;
    }

    private static int indexOf(String[] values, String v) {
        for (int i = 0; i < values.length; i++) if (values[i].equals(v)) return i;
        return 0;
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
