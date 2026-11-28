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

    boolean micOn = true;
    String micMode = "standard"; // standard | raw | camcorder

    boolean chargeLimit = true;
    int chargeStop = 60;         // charging pauses here and resumes 10 points lower

    private static final String PREFS = "settings";
    private static final String KEY = "line";

    /** All settings as "key=value" words: the stored form, and the basis for equality. */
    String toLine() {
        return "camon=" + (cameraOn ? 1 : 0) + " cam=" + camera + " rotate=" + rotation + " mirror=" + (mirror ? 1 : 0)
                + " w=" + width + " h=" + height + " fps=" + fps
                + " micon=" + (micOn ? 1 : 0) + " micmode=" + micMode
                + " chargelimit=" + (chargeLimit ? 1 : 0) + " chargestop=" + chargeStop;
    }

    static Settings fromLine(String line) {
        Map<String, String> kv = new HashMap<>();
        for (String word : line.split(" ")) {
            int eq = word.indexOf('=');
            if (eq > 0) kv.put(word.substring(0, eq), word.substring(eq + 1));
        }
        Settings s = new Settings();
        s.cameraOn = num(kv, "camon", 1) != 0;
        s.camera = num(kv, "cam", s.camera);
        s.rotation = num(kv, "rotate", s.rotation);
        s.mirror = num(kv, "mirror", 0) != 0;
        s.width = num(kv, "w", s.width);
        s.height = num(kv, "h", s.height);
        s.fps = num(kv, "fps", s.fps);
        s.micOn = num(kv, "micon", 1) != 0;
        if (kv.containsKey("micmode")) s.micMode = kv.get("micmode");
        s.chargeLimit = num(kv, "chargelimit", 1) != 0;
        s.chargeStop = num(kv, "chargestop", s.chargeStop);
        return s;
    }

    private static int num(Map<String, String> kv, String key, int def) {
        try {
            return kv.containsKey(key) ? Integer.parseInt(kv.get(key)) : def;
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
