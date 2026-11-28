package local.spareeye;

import android.content.Context;

import java.util.HashMap;
import java.util.Map;

/** User settings, stored on the phone. The PC follows these. */
final class Settings implements Cloneable {
    boolean cameraOn = true;
    int camera = 0;            // index into CameraManager.getCameraIdList(): 0 back, 1 front
    int rotation = 0;          // clockwise degrees applied to the camera image: 0, 90, 180, 270
    boolean mirror = false;
    int width = 1920;          // one of the sizes the camera and encoder support (StreamService.modes)
    int height = 1080;
    int fps = 30;
    int zoom = 10;             // tenths: 10 = 1x, up to the camera's maximum (StreamService.CameraFacts.maxZoom)
    String focus = "auto";     // auto | lock | manual
    int focusPos = 35;         // manual focus: 0 far (infinity) to 100 nearest; see StreamService.diopters
    boolean aeLock = false;    // exposure, held once it settles
    boolean awbLock = false;   // white balance, held once it settles

    boolean micOn = true;
    String micMode = "standard"; // standard | raw | camcorder

    boolean chargeLimit = true;
    int chargeStop = 60;         // charging pauses here and resumes 10 points lower

    private static final String PREFS = "settings";
    private static final String KEY = "line";

    /** All settings as "key=value" words: the stored form, and the basis for equality. */
    String toLine() {
        return "camon=" + (cameraOn ? 1 : 0) + " cam=" + camera + " rotate=" + rotation + " mirror=" + (mirror ? 1 : 0)
                + " w=" + width + " h=" + height + " fps=" + fps + " zoom=" + zoom
                + " focus=" + focus + " focuspos=" + focusPos + " aelock=" + (aeLock ? 1 : 0) + " awblock=" + (awbLock ? 1 : 0)
                + " micon=" + (micOn ? 1 : 0) + " micmode=" + micMode
                + " chargelimit=" + (chargeLimit ? 1 : 0) + " chargestop=" + chargeStop;
    }

    static Settings fromLine(String line) {
        return new Settings().with(line);
    }

    /** These settings with the ones named in "key=value" words replaced; invalid values are ignored. */
    Settings with(String words) {
        Map<String, String> kv = new HashMap<>();
        for (String word : words.split(" ")) {
            int eq = word.indexOf('=');
            if (eq > 0) kv.put(word.substring(0, eq), word.substring(eq + 1));
        }
        Settings s = copy();
        s.cameraOn = num(kv, "camon", cameraOn ? 1 : 0, 0, 1) != 0;
        s.camera = num(kv, "cam", camera, 0, 9);
        s.rotation = num(kv, "rotate", rotation, 0, 270);
        if (s.rotation % 90 != 0) s.rotation = rotation;
        s.mirror = num(kv, "mirror", mirror ? 1 : 0, 0, 1) != 0;
        s.width = num(kv, "w", width, 1, 16384);
        s.height = num(kv, "h", height, 1, 16384);
        s.fps = num(kv, "fps", fps, 1, 1000);
        s.zoom = num(kv, "zoom", zoom, 10, 1000);
        s.focus = pick(kv, "focus", focus, "auto", "lock", "manual");
        s.focusPos = num(kv, "focuspos", focusPos, 0, 100);
        s.aeLock = num(kv, "aelock", aeLock ? 1 : 0, 0, 1) != 0;
        s.awbLock = num(kv, "awblock", awbLock ? 1 : 0, 0, 1) != 0;
        s.micOn = num(kv, "micon", micOn ? 1 : 0, 0, 1) != 0;
        s.micMode = pick(kv, "micmode", micMode, "standard", "raw", "camcorder");
        s.chargeLimit = num(kv, "chargelimit", chargeLimit ? 1 : 0, 0, 1) != 0;
        s.chargeStop = num(kv, "chargestop", chargeStop, 20, 100);
        return s;
    }

    private static String pick(Map<String, String> kv, String key, String def, String... allowed) {
        String v = kv.get(key);
        for (String a : allowed) if (a.equals(v)) return a;
        return def;
    }

    /** The value for `key` if it is a number from `min` to `max`, else `def`. */
    private static int num(Map<String, String> kv, String key, int def, int min, int max) {
        try {
            int v = kv.containsKey(key) ? Integer.parseInt(kv.get(key)) : def;
            return v >= min && v <= max ? v : def;
        } catch (NumberFormatException e) {
            return def;
        }
    }

    static Settings load(Context c) {
        return fromLine(c.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString(KEY, ""));
    }

    void save(Context c) {
        c.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putString(KEY, toLine()).apply();
    }

    @Override
    public boolean equals(Object o) {
        return o instanceof Settings && toLine().equals(((Settings) o).toLine());
    }

    @Override
    public int hashCode() {
        return toLine().hashCode();
    }

    Settings copy() {
        try {
            return (Settings) clone();
        } catch (CloneNotSupportedException e) {
            throw new AssertionError(e);
        }
    }
}
