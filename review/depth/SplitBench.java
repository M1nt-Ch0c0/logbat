import com.blogspot.cdcsutils.lognote.FormatManager;
import java.nio.file.*;
import java.util.*;
public class SplitBench {
    static final String SEP = "\\s+:\\s+|:?\\s+";
    static long run(List<String> input, boolean verify) {
        long total = 0;
        for (String line : input) {
            var fields = FormatManager.Companion.splitLog(line, 7, SEP, null);
            if (verify) {
                for (String f : fields) {
                    for (int i = 0; i < f.length(); i++) total = 31 * total + f.charAt(i);
                    total = 31 * total + 255;
                }
                total = 31 * total + 254;
            } else {
                total += fields.size();
                for (String f : fields) total += f.length();
            }
        }
        return total;
    }
    public static void main(String[] args) throws Exception {
        var input = Files.readAllLines(Path.of(args[0]));
        System.out.println("verify " + Long.toUnsignedString(run(input,true)));
        for (int i=0;i<9;i++) {
            long start = System.nanoTime();
            long sum = run(input,false);
            System.out.println(i+" "+(System.nanoTime()-start)+" "+sum);
        }
    }
}
