import com.blogspot.cdcsutils.lognote.*;
import java.nio.file.Path;
import java.util.StringJoiner;
import java.util.concurrent.atomic.AtomicReference;
import javax.swing.SwingUtilities;

/** Run each reference query from an empty published model in an isolated LogNote home. */
public class ReferenceRows {
    public static void main(String[] args) {
        try {
            Path data = Path.of(args[0]);
            AtomicReference<MainUI> ui = new AtomicReference<>();
            SwingUtilities.invokeAndWait(() -> ui.set(MainUI.Companion.getInstance()));
            var bench = new ModelBench(ui.get());
            int v = LogTableModel.LEVEL_VERBOSE, w = LogTableModel.LEVEL_WARNING;
            record Query(String file, String key, String word, String tag, int level, int count) {}
            for (Query q : new Query[]{
                    new Query("upstream.log","all","","",v,78),
                    new Query("upstream.log","runtime","RuntimeException","",v,11),
                    new Query("upstream.log","binder","","^Binder$",v,33),
                    new Query("upstream.log","warning","","",w,45),
                    new Query("tags.log","zygote","","^zygote$",v,1),
                    new Query("tags.log","package","","^PackageManager$",v,1),
                    new Query("six.log","timeout","timeout","",v,2),
                    new Query("six.log","inline","timeout|-ignore","",v,1),
                    new Query("six.log","color","#1timeout","",v,2),
                    new Query("six.log","unicode","STRASSE","",v,1)
            }) {
                if (!data.resolve(q.file()).toFile().exists()) continue;
                bench.clear(data.resolve("empty.log").toString());
                bench.notices.clear();
                SwingUtilities.invokeAndWait(() -> {
                    String path=data.resolve(q.file()).toString();
                    bench.full.setLogFile(path);
                    bench.full.loadItems(false);
                    bench.filtered.setMMatchCase(false);
                    bench.filtered.getMFilterTokenMgr().set(0,q.tag());
                    bench.filtered.setMFilterLog(q.word());
                    bench.filtered.setMFilterLevel(q.level());
                    bench.filtered.setLogFile(path);
                    bench.filtered.loadItems(false);
                });
                bench.awaitRows(q.count());
                SwingUtilities.invokeAndWait(() -> {
                    var ids = new StringJoiner(",");
                    for (int i = 0; i < bench.filtered.getRowCount(); i++)
                        ids.add(Long.toString(ModelBench.id(bench.filtered,i)));
                    System.out.println("OBS\t"+q.key()+"\t"+ids);
                });
            }
            System.exit(0);
        } catch(Throwable e) {
            e.printStackTrace();
            System.exit(1);
        }
    }
}
