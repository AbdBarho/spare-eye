package local.spareeye;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

/** Starts the streaming service when the phone boots. */
public class BootReceiver extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        context.startService(new Intent(context, StreamService.class));
    }
}
