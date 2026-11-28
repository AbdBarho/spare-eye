package local.phonecam;

import android.content.Context;
import android.content.SharedPreferences;

/** User settings, stored on the phone. The PC follows these. */
final class Settings {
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

    static Settings load(Context c) {
        SharedPreferences p = c.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        Settings s = new Settings();
        s.cameraOn = p.getBoolean("cameraOn", s.cameraOn);
        s.camera = p.getInt("camera", s.camera);
        s.rotation = p.getInt("rotation", s.rotation);
        s.mirror = p.getBoolean("mirror", s.mirror);
        if (p.contains("width")) {
            s.width = p.getInt("width", s.width);
            s.height = p.getInt("height", s.height);
        } else if (p.getInt("resolution", 1080) == 720) { // settings saved by the first version
            s.width = 1280;
            s.height = 720;
        }
        s.fps = p.getInt("fps", s.fps);
        s.micOn = p.getBoolean("micOn", s.micOn);
        s.micMode = p.getString("micMode", s.micMode);
        s.chargeLimit = p.getBoolean("chargeLimit", s.chargeLimit);
        s.chargeStop = p.getInt("chargeStop", s.chargeStop);
        return s;
    }

    void save(Context c) {
        c.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
                .putBoolean("cameraOn", cameraOn)
                .putInt("camera", camera)
                .putInt("rotation", rotation)
                .putBoolean("mirror", mirror)
                .putInt("width", width)
                .putInt("height", height)
                .putInt("fps", fps)
                .remove("resolution")
                .putBoolean("micOn", micOn)
                .putString("micMode", micMode)
                .putBoolean("chargeLimit", chargeLimit)
                .putInt("chargeStop", chargeStop)
                .apply();
    }

    Settings copy() {
        Settings s = new Settings();
        s.cameraOn = cameraOn;
        s.camera = camera;
        s.rotation = rotation;
        s.mirror = mirror;
        s.width = width;
        s.height = height;
        s.fps = fps;
        s.micOn = micOn;
        s.micMode = micMode;
        s.chargeLimit = chargeLimit;
        s.chargeStop = chargeStop;
        return s;
    }
}
