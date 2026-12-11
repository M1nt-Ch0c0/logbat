// Observer/driver for the unmodified LogNote 1.2 release JAR. No model substitution.
import com.blogspot.cdcsutils.lognote.*;
import java.awt.*;
import java.io.*;
import java.util.Arrays;
import javax.swing.*;

public class VisibleLogNote {
    static MainUI ui;
    static void say(String msg) {
        System.out.println("BENCH " + msg);
        System.out.flush();
    }
    static String rect(JTable table) {
        JViewport view = (JViewport) SwingUtilities.getAncestorOfClass(JViewport.class,table);
        Point p = view.getLocationOnScreen();
        return (p.x + 3)+","+(p.y+2)+","+Math.min(470,view.getWidth()-8)+","+Math.min(100,view.getHeight()-6);
    }
    static void run(String[] args) throws Exception {
        Main.Companion.main(new String[0]);
        SwingUtilities.invokeAndWait(() -> {
            ui = MainUI.Companion.getInstance();
            ui.setBounds(0,0,1440,900);
            ui.validate();
        });
        // Ensure the initial window and layout have been published.
        new Robot().waitForIdle();
        say("ready");
        BufferedReader in = new BufferedReader(new InputStreamReader(System.in));
        for (String stage : Arrays.asList("open","filter")) {
            if (!stage.equals(in.readLine())) throw new IOException("wrong stage");
            long[] start = new long[1];
            SwingUtilities.invokeAndWait(() -> {
                if (stage.equals("filter")) ui.getMLogLevelCombo().showPopup();
                start[0] = System.currentTimeMillis();
                if (stage.equals("open")) ui.openFile(args[0],false,false);
                else {
                    ui.getMLogLevelCombo().setSelectedIndex(LogTableModel.LEVEL_INFO);
                    ui.getMLogLevelCombo().hidePopup();
                }
            });
            long deadline = System.nanoTime() + 30000000000L;
            String[] payload = new String[1];
            while (payload[0] == null) {
                if (System.nanoTime()>deadline) throw new IOException("table update timed out");
                SwingUtilities.invokeAndWait(() -> {
                    JTable full=ui.getMFullLogPanel().getMTable();
                    JTable filtered=ui.getMFilteredLogPanel().getMTable();
                    int expected=stage.equals("open")?400000:274988;
                    if (full.getRowCount()!=400000 || filtered.getRowCount()!=expected) return;
                    // Reference fixture: row 0 is raw, row 1 is debug and row 2 is info.
                    int second=Integer.parseInt(filtered.getValueAt(1,0).toString().trim());
                    if(second!=(stage.equals("open")?1:2)) throw new IllegalStateException("wrong filtered row");
                    payload[0] = rect(filtered) + (stage.equals("open")?" "+rect(full):"");
                });
                if(payload[0]==null)Thread.sleep(8);
            }
            Toolkit.getDefaultToolkit().sync();
            say(stage+" "+start[0]+" "+payload[0]);
        }
        in.readLine();  // Keep the settled window on screen until the sampling process releases it.
    }
    public static void main(String[] args) {
        try {run(args);System.exit(0);}
        catch(Throwable e){e.printStackTrace();System.exit(1);}
    }
}
