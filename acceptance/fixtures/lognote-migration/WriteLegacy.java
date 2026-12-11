import com.blogspot.cdcsutils.lognote.*;
import java.util.ArrayList;
import java.util.List;

public class WriteLegacy {
    public static void main(String[] args) throws Exception {
        ConfigManager settings = ConfigManager.Companion.getInstance();
        settings.saveFilters(new ArrayList<>(List.of(
            new CustomListManager.CustomElement("网络", "timeout|retry", true),
            new CustomListManager.CustomElement("异常", "error", false))));
        settings.saveCmds(new ArrayList<>(List.of(
            new CustomListManager.CustomElement("示例命令", "echo migration-check", false))));
        settings.savePackages(new ArrayList<>(List.of("com.example.app|true", "com.example.extra|false")));
        settings.saveItems(new String[]{"SHOW_LOG_0","SHOW_LOG_1","SEARCH_LOG_0","SHOW_LOG_CHECK","TOOL_TEST_ENABLE","LOG_FORMAT"},
                           new String[]{"timeout","retry","idle","true","false","示例分号"});
        FormatManager formats = FormatManager.Companion.getInstance();
        formats.setItems(new String[]{"0_NAME","0_SEPARATOR","0_TOKEN_COUNT","0_LOG_NTH","0_COLUMN_NAMES","0_LEVEL_NTH",
                 "0_LEVEL_3","0_LEVEL_5","0_TOKEN_NAME_0","0_TOKEN_NTH_0","0_TOKEN_SAVE_FILTER_0","0_PID_TOK_IDX","0_SAMPLE_TEXT"},
            new String[]{"示例分号",";","3","2","PID,0,60|级别,1,70|正文,2,-1","1","INFO","ERROR","PID","0","true","0","12;INFO;ready"});
        AgingTestManager triggers = AgingTestManager.Companion.getInstance();
        triggers.setItems(new String[]{"0_TRIGGER_NAME","0_TRIGGER_FILTER","0_TRIGGER_ACTION","0_TRIGGER_ACTION_PARAMETER","0_TRIGGER_ONCE"},
                          new String[]{"只记录模板","timeout","1","echo never-run-by-import","true"});
        java.lang.reflect.Method save = PropertiesBase.class.getDeclaredMethod("saveXml");
        save.setAccessible(true);
        if (!(Boolean) save.invoke(formats) || !(Boolean) save.invoke(triggers))
            throw new Exception("official XML writer failed");
        System.exit(0);
    }
}
